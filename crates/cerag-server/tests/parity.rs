//! The permission parity suite (BP-24 task 24.6, EVAL-055, SEC-020 to SEC-028).
//!
//! For sampled users, a service, and an operator, every CERAG tool is called over MCP Streamable HTTP
//! with a bearer token, for every repository, and each answer is compared with what the code host
//! allows:
//! - a repository the host lets the caller read is served, and nothing in the answer comes from any
//!   other repository (results, counts, graph edges, context packs);
//! - a repository the host does not let the caller read gives exactly the answer a repository that
//!   does not exist gives, and none of its content.
//!
//! The host is the fake GitHub (real Git repositories; permissions with collaborators, teams,
//! organisation members, internal visibility and a private fork). Permissions reach CERAG only through
//! the pipeline. Revocation is then timed end to end, through an event and through reconciliation, and
//! cross-tenant probes are refused.

mod fakehost;

use cerag_authz::access::Resolver;
use cerag_authz::audit::{self, AuditLog, MemoryAudit};
use cerag_authz::token::testing::Signer;
use cerag_authz::token::{Jwks, KeySource, Keys, Validator};
use cerag_authz::{AuthConfig, AuthzStore, Grant, IssuerConfig, MemoryStore};
use cerag_catalog::{Catalog, Index, IngestOptions, ingest};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_mcp::auth::HttpAuth;
use cerag_server::bus::MemoryBus;
use cerag_server::gateway::Gateway;
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions};
use cerag_tools::cursor::CursorKey;
use cerag_tools::{Engine, Profile, RepoTarget};
use fakehost::{Acl, FakeHost, repo_event_payload, signed};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const SECRET: &str = "webhook-secret";
const ISS: &str = "https://idp.acme.test";
const RESOURCE: &str = "https://cerag.acme.test/mcp";
const CLIENT: &str = "https://agent.acme.test/client.json";
const SERVICE: &str = "https://ci.acme.test/client.json";

/// Repositories and who may read them on the host.
const REPOS: [&str; 6] = [
    "acme/app",      // private: octo directly, dev through the team acme/core
    "acme/site",     // public
    "acme/tools",    // internal: every member of acme, and lead
    "acme/app-fork", // private fork of acme/app: only lead (SEC-028)
    "acme/vault",    // private: lead only
    "other/lib",     // another organisation's private repository: stranger only
];
/// Users, by host login; `None` is a user with no login on the host.
const USERS: [Option<&str>; 6] = [
    Some("octo"),
    Some("dev"),
    Some("member"),
    Some("lead"),
    Some("stranger"),
    None,
];

/// One valid call per tool (the full profile, all 16).
fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("repo_map", json!({})),
        ("tree", json!({"depth": 2})),
        ("search", json!({"query": "marker"})),
        ("outline", json!({"path": "src/server.py"})),
        ("open", json!({"target": "src/server.py"})),
        ("symbol", json!({"name": "HttpServer"})),
        ("references", json!({"symbol": "src/server.py#route"})),
        (
            "graph",
            json!({"symbol": "src/server.py#HttpServer.handle_request", "relation": "callees"}),
        ),
        (
            "dependencies",
            json!({"target": "src/server.py", "direction": "in"}),
        ),
        ("impact", json!({"symbol": "src/server.py#route"})),
        ("tests", json!({"symbol": "src/server.py#route"})),
        ("history", json!({"target": "src/server.py", "mode": "blame"})),
        ("index_status", json!({})),
        (
            "context_pack",
            json!({"seeds": ["src/server.py#route"], "budget_tokens": 2000}),
        ),
        (
            "validate",
            json!({"text": "Routing is in src/server.py:5-6 and `route`."}),
        ),
        ("issues", json!({})),
    ]
}

fn marker(full: &str) -> String {
    // Closed at both ends, so no marker is a substring of another.
    format!("marker_{}_end", full.replace(['/', '-'], "_"))
}

fn files(full: &str) -> Vec<(String, String)> {
    let m = marker(full);
    vec![
        (
            "src/server.py".into(),
            "class HttpServer:\n    def handle_request(self, req):\n        return route(req)\n\n\ndef route(req):\n    return req\n".into(),
        ),
        ("src/main.py".into(), "from src.server import route\n\n\ndef main():\n    return route(1)\n".into()),
        ("tests/test_server.py".into(), "from src.server import route\n\n\ndef test_route():\n    assert route(1) == 1\n".into()),
        (format!("src/{m}.py"), format!("def {m}():\n    return \"{m} value\"\n")),
    ]
}

fn connector(host: &FakeHost) -> GitHub {
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("test-token".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    GitHub::new(cfg).unwrap()
}

fn cat(full: &str) -> String {
    format!("github.com/{full}")
}

struct World {
    _dir: tempfile::TempDir,
    host: FakeHost,
    store: Arc<MemoryStore>,
    audit: Arc<MemoryAudit>,
    pipeline: Arc<Pipeline<cerag_cas::MemoryStore>>,
    gateway: Arc<Gateway>,
    signer: Signer,
    port: u16,
}

fn auth_config(resource: &str, issuer: &str) -> AuthConfig {
    let mut i = IssuerConfig::new(issuer);
    i.login_claims.insert("github.com".into(), "github_login".into());
    i.operators.push("ops-1".into());
    let mut c = AuthConfig::new(resource, vec![i]);
    c.services.push(cerag_authz::identity::ServiceConfig {
        client_id: SERVICE.into(),
        repos: vec![cat("acme/site"), cat("acme/app")],
    });
    c.limits.per_identity_per_minute = 100_000;
    c.limits.per_tenant_per_minute = 100_000;
    c
}

/// Starts an authenticated MCP server for `engine` on a background runtime; returns its port.
fn serve(engine: Engine, auth: Arc<HttpAuth>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    listener.set_nonblocking(true).unwrap();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(listener).unwrap();
            let hosts = cerag_mcp::loopback_hosts(port);
            cerag_mcp::serve_http(
                cerag_api::Api::new(engine, Profile::Full),
                l,
                hosts,
                Some(auth),
                std::future::pending(),
            )
            .await
            .unwrap();
        });
    });
    port
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let idx = Index::open(dir.path().join("idx")).unwrap();
    let mut targets = Vec::new();
    for full in REPOS {
        let (o, n) = full.split_once('/').unwrap();
        let fs = files(full);
        let refs: Vec<(&str, &str)> = fs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let r = host.repo(dir.path(), o, n, &refs);
        let git = cerag_git::Repo::open(&r.work).unwrap();
        let opts = IngestOptions {
            repo_name: cat(full),
            rev: "HEAD".into(),
            ref_name: "HEAD".into(),
            config_hash: "c".into(),
            isolation: Default::default(),
        };
        ingest(&git, &idx.store, &idx.catalog, &opts).unwrap();
        targets.push(RepoTarget {
            root: std::fs::canonicalize(&r.work).unwrap(),
            name: cat(full),
        });
    }
    host.set_team("acme/core", &["dev"]);
    host.set_members("acme", &["octo", "dev", "member", "lead"]);
    host.set_members("other", &["stranger"]);
    host.set_access(
        "acme",
        "app",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["octo".into()],
            teams: vec!["acme/core".into()],
            fork: false,
        },
    );
    host.set_access(
        "acme",
        "site",
        Acl {
            visibility: "public".into(),
            ..Default::default()
        },
    );
    host.set_access(
        "acme",
        "tools",
        Acl {
            visibility: "internal".into(),
            collaborators: vec!["lead".into()],
            ..Default::default()
        },
    );
    host.set_access(
        "acme",
        "app-fork",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["lead".into()],
            fork: true,
            ..Default::default()
        },
    );
    host.set_access(
        "acme",
        "vault",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["lead".into()],
            ..Default::default()
        },
    );
    host.set_access(
        "other",
        "lib",
        Acl {
            visibility: "private".into(),
            collaborators: vec!["stranger".into()],
            ..Default::default()
        },
    );

    // Permissions reach CERAG only through the pipeline.
    let gh: Arc<dyn Connector> = Arc::new(connector(&host));
    let bus = Arc::new(MemoryBus::new());
    let store = Arc::new(MemoryStore::default());
    let audit = Arc::new(MemoryAudit::new("acme"));
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    let pipeline = Arc::new(
        Pipeline::new(
            bus.clone(),
            vec![gh.clone()],
            Arc::new(Catalog::in_memory().unwrap()),
            Arc::new(cerag_cas::MemoryStore::default()),
            Arc::new(MemoryNotifier::default()),
            opts,
        )
        .unwrap()
        .with_permissions(store.clone())
        .with_audit(audit.clone()),
    );
    for full in REPOS {
        let (o, n) = full.split_once('/').unwrap();
        pipeline.sync_access(&RepoName::new("github.com", o, n)).unwrap();
    }
    let gateway = Gateway::new(vec![gh], bus);

    let signer = Signer::new("key-1");
    let cfg = auth_config(RESOURCE, ISS);
    let validator = Validator {
        issuer: ISS.into(),
        audiences: cfg.all_audiences(),
        keys: Keys::new(KeySource::Static(Jwks {
            keys: vec![signer.jwk()],
        })),
        leeway: 30,
    };
    let resolver = Arc::new(Resolver::new(store.clone(), Duration::from_secs(30)));
    let auth = Arc::new(HttpAuth::new(
        cfg,
        vec![validator],
        resolver,
        audit.clone(),
        "acme",
    ));
    let engine = Engine::new(idx, CursorKey::from_bytes([7; 32]), targets);
    let port = serve(engine, auth);
    World {
        _dir: dir,
        host,
        store,
        audit,
        pipeline,
        gateway,
        signer,
        port,
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Who calls.
#[derive(Clone, Copy, Debug)]
enum Who {
    User(Option<&'static str>),
    Service,
    Operator,
}

impl World {
    fn token(&self, who: Who) -> String {
        let (sub, client, login) = match who {
            Who::User(Some(l)) => (format!("sub-{l}"), CLIENT, Some(l)),
            Who::User(None) => ("sub-nologin".to_string(), CLIENT, None),
            Who::Service => (SERVICE.to_string(), SERVICE, None),
            Who::Operator => ("ops-1".to_string(), CLIENT, None),
        };
        let mut c = json!({"iss": ISS, "aud": RESOURCE, "sub": sub, "exp": now() + 600, "iat": now(),
            "scope": "cerag.read", "client_id": client});
        if let Some(l) = login {
            c["github_login"] = json!(l);
        }
        self.signer.sign(&c)
    }

    /// Whether the host lets `who` read `full`; services and operators by their own rules.
    fn host_allows(&self, who: Who, full: &str, granted: &[String]) -> bool {
        match who {
            Who::User(login) => self.host.can_read(login, full),
            Who::Service => [cat("acme/site"), cat("acme/app")].contains(&cat(full)),
            Who::Operator => granted.contains(&cat(full)),
        }
    }
}

/// One MCP request over HTTP/1.0: (status, headers, body).
fn http(port: u16, path: &str, token: Option<&str>, body: Option<&Value>) -> (u16, String, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let payload = body.map(|b| serde_json::to_vec(b).unwrap()).unwrap_or_default();
    let mut head = match body {
        Some(b) => {
            let mut routing = format!("Mcp-Method: {}\r\n", b["method"].as_str().unwrap());
            if let Some(name) = b["params"]["name"].as_str() {
                routing.push_str(&format!("Mcp-Name: {name}\r\n"));
            }
            format!(
                "POST {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
                 Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2026-07-28\r\n{routing}\
                 Content-Length: {}\r\n",
                payload.len()
            )
        }
        None => format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n"),
    };
    if let Some(t) = token {
        head.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).unwrap();
    s.write_all(&payload).unwrap();
    let mut out = Vec::new();
    let _ = s.read_to_end(&mut out);
    let text = String::from_utf8_lossy(&out).into_owned();
    let (h, b) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = h
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, h.to_string(), b.to_string())
}

fn meta() -> Value {
    json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "parity", "version": "1"},
    })
}

fn message(body: &str) -> Value {
    if let Ok(v) = serde_json::from_str(body) {
        return v;
    }
    let data = body
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(str::trim)
        .find(|d| !d.is_empty())
        .unwrap_or_else(|| panic!("no message in {body}"));
    serde_json::from_str(data).unwrap()
}

/// Calls a tool; returns (isError, structuredContent, whole body).
fn tool(port: u16, token: &str, repo: Option<&str>, name: &str, args: &Value) -> (bool, Value, String) {
    let path = match repo {
        Some(r) => format!("/mcp?repo={}", r.replace('/', "%2F")),
        None => "/mcp".into(),
    };
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"_meta": meta(), "name": format!("cerag_{name}"), "arguments": args}});
    let (status, _, body) = http(port, &path, Some(token), Some(&req));
    assert_eq!(status, 200, "{name} {repo:?}: {body}");
    let m = message(&body);
    let r = &m["result"];
    (
        r["isError"].as_bool().unwrap_or(true),
        r["structuredContent"].clone(),
        body,
    )
}

#[test]
fn every_tool_answers_exactly_what_the_host_allows() {
    let w = world();
    let started = Instant::now();
    let mut grant: Vec<String> = Vec::new();
    let mut checked = 0;
    let mut leaks = Vec::new();
    let callers: Vec<Who> = USERS
        .iter()
        .map(|u| Who::User(*u))
        .chain([Who::Service, Who::Operator, Who::Operator])
        .collect();
    let mut operator_rounds = 0;
    for who in callers {
        if matches!(who, Who::Operator) {
            operator_rounds += 1;
            if operator_rounds == 2 {
                // Break-glass: a grant for one repository, audited.
                grant = vec![cat("acme/vault")];
                w.store
                    .put_grant(&Grant {
                        id: "bg-parity".into(),
                        operator: format!("{ISS}#ops-1"),
                        repos: grant.clone(),
                        reason: "INC-1".into(),
                        granted_by: "lead".into(),
                        expires_at: now() + 600,
                    })
                    .unwrap();
            }
        }
        let token = w.token(who);
        for (name, args) in calls() {
            // The answer for a repository that does not exist, as this caller sees it.
            let (missing_err, missing, _) = tool(w.port, &token, Some("github.com/acme/none"), name, &args);
            assert!(missing_err, "{who:?} {name}: a missing repository must fail");
            for full in REPOS {
                checked += 1;
                let allowed = w.host_allows(who, full, &grant);
                let (is_err, s, body) = tool(w.port, &token, Some(&cat(full)), name, &args);
                let others: Vec<String> = REPOS.iter().filter(|r| **r != full).map(|r| marker(r)).collect();
                if allowed {
                    if is_err || s["scope"]["repo"] != json!(cat(full)) {
                        leaks.push(format!(
                            "{who:?} {name} {full}: refused but the host allows it: {s}"
                        ));
                    }
                } else if !is_err || s != missing || body.contains(&marker(full)) {
                    leaks.push(format!(
                        "{who:?} {name} {full}: answered where the host refuses: {}",
                        &body[..body.len().min(300)]
                    ));
                }
                // Nothing from any other repository, ever (derived data, counts, edges, packs).
                if let Some(m) = others.iter().find(|m| body.contains(m.as_str())) {
                    leaks.push(format!("{who:?} {name} {full}: contains {m}"));
                }
            }
            // Without a selection: a repository the caller may read, or nothing.
            let (is_err, s, body) = tool(w.port, &token, None, name, &args);
            let readable: Vec<&str> = REPOS
                .iter()
                .copied()
                .filter(|r| w.host_allows(who, r, &grant))
                .collect();
            match (is_err, s["scope"]["repo"].as_str()) {
                (false, Some(r)) if readable.iter().any(|x| cat(x) == r) => {}
                (true, _) if readable.is_empty() && body.contains("no repository you can read") => {}
                _ => leaks.push(format!(
                    "{who:?} {name} default: {}",
                    &body[..body.len().min(300)]
                )),
            }
        }
    }
    eprintln!(
        "parity: {checked} tool calls over {} tools, {} repositories, {} callers in {:?}; leaks {}",
        calls().len(),
        REPOS.len(),
        USERS.len() + 3,
        started.elapsed(),
        leaks.len()
    );
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));

    // The audit log: one chained record per call, attributable, metadata only.
    let records = w.audit.read(0, usize::MAX).unwrap();
    audit::verify(&records, audit::GENESIS).unwrap();
    let calls_logged = records
        .iter()
        .filter(|r| matches!(r.event.action.as_str(), "tool.call" | "breakglass.use"))
        .count();
    assert!(
        calls_logged >= checked,
        "{calls_logged} records for {checked} calls"
    );
    assert!(
        records
            .iter()
            .filter(|r| r.event.action == "tool.call")
            .all(|r| r.event.run_id.is_some() && r.event.actor.contains('#'))
    );
    let bg: Vec<_> = records
        .iter()
        .filter(|r| r.event.action == "breakglass.use")
        .collect();
    assert!(!bg.is_empty() && bg.iter().all(|r| r.event.detail["break_glass"] == "bg-parity"));
    let text = serde_json::to_string(&records).unwrap();
    assert!(
        !text.contains(&w.token(Who::User(Some("octo")))[..40]),
        "no token in the audit log"
    );
    assert!(
        !text.contains("marker_"),
        "no repository content in the audit log"
    );
}

#[test]
fn unauthenticated_and_cross_tenant_requests_are_refused() {
    let w = world();
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {"_meta": meta()}});
    // No token: 401 with the resource metadata.
    let (status, head, _) = http(w.port, "/mcp", None, Some(&list));
    assert_eq!(status, 401);
    assert!(head.to_ascii_lowercase().contains("www-authenticate: bearer resource_metadata=\"https://cerag.acme.test/.well-known/oauth-protected-resource/mcp\""), "{head}");
    let (status, _, body) = http(w.port, "/.well-known/oauth-protected-resource/mcp", None, None);
    assert_eq!(status, 200);
    let doc: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(doc["authorization_servers"], json!([ISS]));
    assert_eq!(doc["resource"], RESOURCE);
    // Another tenant's authorization server, and a token minted for another resource.
    let beta = Signer::new("key-1");
    let foreign = beta.sign(
        &json!({"iss": "https://idp.beta.test", "aud": RESOURCE, "sub": "sub-octo",
        "exp": now() + 600, "scope": "cerag.read", "client_id": CLIENT, "github_login": "octo"}),
    );
    assert_eq!(http(w.port, "/mcp", Some(&foreign), Some(&list)).0, 401);
    let other_resource = w.signer.sign(
        &json!({"iss": ISS, "aud": "https://cerag.beta.test/mcp", "sub": "sub-octo",
        "exp": now() + 600, "scope": "cerag.read", "client_id": CLIENT, "github_login": "octo"}),
    );
    assert_eq!(http(w.port, "/mcp", Some(&other_resource), Some(&list)).0, 401);
    // Same issuer and key name, another key: the signature fails.
    let forged = Signer::new("key-1").sign(&json!({"iss": ISS, "aud": RESOURCE, "sub": "sub-octo",
        "exp": now() + 600, "scope": "cerag.read", "client_id": CLIENT, "github_login": "octo"}));
    assert_eq!(http(w.port, "/mcp", Some(&forged), Some(&list)).0, 401);
    // A valid token in the URL is refused.
    let t = w.token(Who::User(Some("octo")));
    assert_eq!(
        http(w.port, &format!("/mcp?access_token={t}"), None, Some(&list)).0,
        400
    );
    // A valid token works.
    assert_eq!(http(w.port, "/mcp", Some(&t), Some(&list)).0, 200);
    let denied = w
        .audit
        .read(0, usize::MAX)
        .unwrap()
        .into_iter()
        .filter(|r| r.event.action == "auth.denied")
        .count();
    assert!(denied >= 5, "{denied}");
}

#[test]
fn revocation_is_timed_end_to_end() {
    let w = world();
    let stop = Arc::new(AtomicBool::new(false));
    let _workers = w.pipeline.run(stop.clone());
    let app = cat("acme/app");
    let search = json!({"query": "marker"});
    let readable = |who: &str| {
        let (is_err, s, _) = tool(
            w.port,
            &w.token(Who::User(Some(Box::leak(who.to_string().into_boxed_str())))),
            Some(&app),
            "search",
            &search,
        );
        !is_err && s["scope"]["repo"] == json!(app)
    };
    assert!(readable("octo"));
    // Through an event: the host removes octo and sends `member` removed.
    w.host.edit_access("acme/app", |a| a.collaborators.clear());
    let t = Instant::now();
    let body = serde_json::to_vec(&repo_event_payload("acme", "app", "removed")).unwrap();
    let (status, _) = w
        .gateway
        .receive("github.com", &signed(SECRET, "member", "rev-1", &body), &body);
    assert_eq!(status.as_u16(), 202);
    while readable("octo") {
        assert!(
            t.elapsed() < Duration::from_secs(300),
            "revocation through an event took over 5 minutes"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    let by_event = t.elapsed();

    // Through reconciliation only: no event; reconciliation runs every 2 seconds here.
    let _rec = w.pipeline.reconcile_every(
        vec![RepoName::new("github.com", "acme", "app")],
        Duration::from_secs(2),
        stop.clone(),
    );
    std::thread::sleep(Duration::from_millis(500));
    assert!(readable("dev"));
    w.host.set_team("acme/core", &[]);
    let t = Instant::now();
    while readable("dev") {
        assert!(
            t.elapsed() < Duration::from_secs(3600),
            "revocation through reconciliation took over an hour"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let by_reconciliation = t.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    eprintln!(
        "revocation, webhook to denied over HTTP: by event {by_event:?}; by reconciliation every 2 s {by_reconciliation:?}"
    );
    assert!(by_event < Duration::from_secs(300));
}
