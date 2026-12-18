//! Path-level permission parity (BP-55 exit criterion, SEC-025): inside one repository whose paths have
//! their own readers, every tool is called over MCP Streamable HTTP with a bearer token, by users with
//! every combination of rules, and each answer is compared with what the rules allow:
//! - nothing from a path the caller may not read appears in any answer (content, file and symbol
//!   names, commit messages of commits that touched it, review comments, counts of its symbols);
//! - what they may read is found (search finds each readable marker; `open` opens each readable file);
//! - before a caller's audience index is built they get nothing, not the whole repository.
//!
//! The repository's permission comes from the fake GitHub through the pipeline; the path rules are
//! mirrored into the same store. Markers are closed at both ends so none is a substring of another.

mod fakehost;

use cerag_authz::access::Resolver;
use cerag_authz::audit::MemoryAudit;
use cerag_authz::token::testing::Signer;
use cerag_authz::token::{Jwks, KeySource, Keys, Validator};
use cerag_authz::{AuthConfig, AuthzStore, IssuerConfig, MemoryStore, PathRule, PathRules};
use cerag_catalog::{Catalog, Index, IngestOptions, ingest};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_mcp::auth::HttpAuth;
use cerag_server::bus::MemoryBus;
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions};
use cerag_tools::cursor::CursorKey;
use cerag_tools::{Engine, Profile, RepoTarget};
use fakehost::{Acl, FakeHost, write};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ISS: &str = "https://idp.acme.test";
const RESOURCE: &str = "https://cerag.acme.test/mcp";
const CLIENT: &str = "https://agent.acme.test/client.json";
const SERVICE: &str = "https://ci.acme.test/client.json";
const MONO: &str = "github.com/acme/mono";

/// Users by host login. `boss` reads every rule (the whole index); `stranger` cannot read the
/// repository at all; `None` has no login on the host.
const USERS: [Option<&str>; 7] = [
    Some("octo"),
    Some("dev"),
    Some("lead"),
    Some("member"),
    Some("boss"),
    Some("stranger"),
    None,
];

/// (area, a file in it, the marker in that file).
const AREAS: [(&str, &str, &str); 5] = [
    ("public", "public/api.py", "marker_public_end"),
    ("secret", "secret/key.py", "marker_secret_end"),
    ("team", "team/plan.py", "marker_team_end"),
    ("team_open", "team/open/readme.py", "marker_teamopen_end"),
    ("prod", "config/prod.py", "marker_prod_end"),
];

/// A commit that changed `secret/` and `public/` together: its message names the secret marker.
const MIXED_COMMIT: &str = "marker_secretcommit_end";

fn rules() -> PathRules {
    let rule = |path: &str, readers: &[&str]| PathRule {
        path: path.into(),
        readers: readers.iter().map(|r| r.to_string()).collect(),
    };
    PathRules {
        repo: MONO.into(),
        rules: vec![
            rule("secret/", &["lead", "boss"]),
            rule("team/**", &["dev", "lead", "boss"]),
            rule("team/open/", &["*"]),
            rule("config/prod.py", &["octo", "boss"]),
        ],
        source: "path_parity".into(),
        synced_at: 1,
    }
}

/// Whether `login` may read `path` by the rules: the ground truth, written out by hand.
fn rule_allows(login: Option<&str>, path: &str) -> bool {
    let l = login.unwrap_or("");
    if path.starts_with("team/open/") {
        return true;
    }
    if path.starts_with("secret/") {
        return ["lead", "boss"].contains(&l);
    }
    if path.starts_with("team/") {
        return ["dev", "lead", "boss"].contains(&l);
    }
    if path == "config/prod.py" {
        return ["octo", "boss"].contains(&l);
    }
    true
}

fn files() -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = AREAS
        .iter()
        .map(|(area, path, m)| {
            (
                path.to_string(),
                format!(
                    "# {m}\nimport os\n\n\nclass {area}_{m}:\n    def run(self):\n        return \"{m} value\"\n\n\ndef helper_{area}():\n    return {area}_{m}().run()\n"
                ),
            )
        })
        .collect();
    out.push((
        "src/server.py".into(),
        "from public.api import helper_public\n\n\nclass HttpServer:\n    def handle_request(self, req):\n        return route(req)\n\n\ndef route(req):\n    return helper_public()\n".into(),
    ));
    out.push((
        "tests/test_server.py".into(),
        "from src.server import route\n\n\ndef test_route():\n    assert route(1)\n".into(),
    ));
    out
}

fn calls() -> Vec<(&'static str, Value)> {
    let mut v = vec![
        ("repo_map", json!({})),
        ("tree", json!({"depth": 4})),
        ("search", json!({"query": "marker"})),
        ("search", json!({"query": "value", "mode": "lexical"})),
        ("search", json!({"query": MIXED_COMMIT})),
        ("symbol", json!({"name": "run"})),
        ("references", json!({"symbol": "src/server.py#route"})),
        (
            "graph",
            json!({"symbol": "src/server.py#route", "relation": "callees"}),
        ),
        (
            "dependencies",
            json!({"target": "src/server.py", "direction": "out"}),
        ),
        ("impact", json!({"symbol": "src/server.py#route"})),
        ("tests", json!({"symbol": "src/server.py#route"})),
        ("history", json!({})),
        ("history", json!({"target": "public/api.py"})),
        ("history", json!({"target": "public/api.py", "mode": "blame"})),
        ("history", json!({"target": "public/api.py", "mode": "cochange"})),
        ("history", json!({"target": "public/api.py", "mode": "diff"})),
        ("index_status", json!({})),
        (
            "context_pack",
            json!({"seeds": ["src/server.py#route"], "budget_tokens": 4000}),
        ),
        ("issues", json!({})),
        ("builds", json!({})),
    ];
    for (area, path, m) in AREAS {
        v.push(("search", json!({"query": m})));
        v.push(("open", json!({"target": path})));
        v.push(("outline", json!({"path": path})));
        v.push(("symbol", json!({"name": format!("{area}_{m}")})));
        v.push((
            "validate",
            json!({"text": format!("See {path}:1-2 and `{area}_{m}`.")}),
        ));
        v.push(("history", json!({"target": path, "mode": "blame"})));
    }
    v
}

fn connector(host: &FakeHost) -> GitHub {
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("test-token".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some("s".into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    GitHub::new(cfg).unwrap()
}

struct World {
    _dir: tempfile::TempDir,
    host: FakeHost,
    store: Arc<MemoryStore>,
    idx_dir: std::path::PathBuf,
    work: std::path::PathBuf,
    signer: Signer,
    port: u16,
}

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

fn git(dir: &std::path::Path, args: &[&str]) {
    let st = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.com")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.com")
        .status()
        .unwrap();
    assert!(st.success(), "git {args:?}");
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let fs = files();
    let refs: Vec<(&str, &str)> = fs.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
    let r = host.repo(dir.path(), "acme", "mono", &refs);
    // A commit over secret/ and public/ whose message names the secret marker, then a public one.
    write(&r.work, "secret/key.py", "# marker_secret_end rotated\nKEY = 2\n");
    write(&r.work, "public/api.py", &format!("{}\nVERSION = 2\n", fs[0].1));
    git(&r.work, &["add", "-A"]);
    git(
        &r.work,
        &["commit", "-q", "-m", &format!("rotate {MIXED_COMMIT}")],
    );
    write(&r.work, "public/api.py", &format!("{}\nVERSION = 3\n", fs[0].1));
    git(&r.work, &["commit", "-q", "-am", "bump the public version"]);
    host.set_access(
        "acme",
        "mono",
        Acl {
            visibility: "private".into(),
            collaborators: ["octo", "dev", "lead", "member", "boss"]
                .map(String::from)
                .to_vec(),
            ..Default::default()
        },
    );
    // The repository's permission reaches CERAG through the pipeline, as in production.
    let gh: Arc<dyn Connector> = Arc::new(connector(&host));
    let store = Arc::new(MemoryStore::default());
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    let pipeline = Pipeline::new(
        Arc::new(MemoryBus::new()),
        vec![gh],
        Arc::new(Catalog::in_memory().unwrap()),
        Arc::new(cerag_cas::MemoryStore::default()),
        Arc::new(MemoryNotifier::default()),
        opts,
    )
    .unwrap()
    .with_permissions(store.clone());
    pipeline
        .sync_access(&RepoName::new("github.com", "acme", "mono"))
        .unwrap();
    let idx_dir = dir.path().join("idx");
    let idx = Index::open(&idx_dir).unwrap();
    let git_repo = cerag_git::Repo::open(&r.work).unwrap();
    ingest(
        &git_repo,
        &idx.store,
        &idx.catalog,
        &IngestOptions {
            repo_name: MONO.into(),
            rev: "HEAD".into(),
            ref_name: "HEAD".into(),
            config_hash: "c".into(),
            isolation: Default::default(),
        },
    )
    .unwrap();
    store.put_path_rules(&rules()).unwrap();

    let signer = Signer::new("key-1");
    let mut i = IssuerConfig::new(ISS);
    i.login_claims.insert("github.com".into(), "github_login".into());
    let mut cfg = AuthConfig::new(RESOURCE, vec![i]);
    cfg.services.push(cerag_authz::identity::ServiceConfig {
        client_id: SERVICE.into(),
        repos: vec![MONO.into()],
    });
    cfg.limits.per_identity_per_minute = 1_000_000;
    cfg.limits.per_tenant_per_minute = 1_000_000;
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
        Arc::new(MemoryAudit::new("acme")),
        "acme",
    ));
    let engine = Engine::new(
        idx,
        CursorKey::from_bytes([7; 32]),
        vec![RepoTarget {
            root: std::fs::canonicalize(&r.work).unwrap(),
            name: MONO.into(),
        }],
    );
    let port = serve(engine, auth);
    World {
        _dir: dir,
        host,
        store,
        idx_dir,
        work: r.work.clone(),
        signer,
        port,
    }
}

impl World {
    /// Builds the audience indexes, as the pipeline does after indexing HEAD.
    fn build_audiences(&self) -> cerag_server::paths::AudienceReport {
        let idx = Index::open(&self.idx_dir).unwrap();
        let git = cerag_git::Repo::open(&self.work).unwrap();
        let head = git.resolve("HEAD").unwrap();
        cerag_server::paths::build(
            &git,
            &idx.store,
            &idx.catalog,
            self.store.as_ref(),
            MONO,
            &head,
            Default::default(),
        )
        .unwrap()
    }

    fn token(&self, who: Option<&str>, service: bool) -> String {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (sub, client) = if service {
            (SERVICE.to_string(), SERVICE)
        } else {
            (format!("sub-{}", who.unwrap_or("nologin")), CLIENT)
        };
        let mut c = json!({"iss": ISS, "aud": RESOURCE, "sub": sub, "exp": now + 600, "iat": now,
            "scope": "cerag.read", "client_id": client});
        if let (Some(l), false) = (who, service) {
            c["github_login"] = json!(l);
        }
        self.signer.sign(&c)
    }
}

fn http(port: u16, token: &str, body: &Value) -> (u16, String) {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(120))).unwrap();
    let payload = serde_json::to_vec(body).unwrap();
    let mut head = format!(
        "POST /mcp HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nMCP-Protocol-Version: 2026-07-28\r\n\
         Mcp-Method: {}\r\nContent-Length: {}\r\nAuthorization: Bearer {token}\r\n",
        body["method"].as_str().unwrap(),
        payload.len()
    );
    if let Some(name) = body["params"]["name"].as_str() {
        head.push_str(&format!("Mcp-Name: {name}\r\n"));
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
    (status, b.to_string())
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

/// Calls a tool on the monorepo; returns (isError, structuredContent, whole body).
fn tool(port: u16, token: &str, name: &str, args: &Value) -> (bool, Value, String) {
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
        "io.modelcontextprotocol/clientInfo": {"name": "path-parity", "version": "1"},
    });
    let req = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"_meta": meta, "name": format!("cerag_{name}"), "arguments": args}});
    let (status, body) = http(port, token, &req);
    assert_eq!(status, 200, "{name}: {body}");
    let m = message(&body);
    let r = &m["result"];
    (
        r["isError"].as_bool().unwrap_or(true),
        r["structuredContent"].clone(),
        body,
    )
}

/// The markers a caller must never see: those of areas they may not read, and the mixed commit's
/// message unless they may read everything it changed.
fn forbidden(login: Option<&str>) -> Vec<&'static str> {
    let mut f: Vec<&str> = AREAS
        .iter()
        .filter(|(_, p, _)| !rule_allows(login, p))
        .map(|(_, _, m)| *m)
        .collect();
    if !(rule_allows(login, "secret/key.py") && rule_allows(login, "public/api.py")) {
        f.push(MIXED_COMMIT);
    }
    f
}

#[test]
fn every_tool_answers_only_from_the_paths_each_caller_may_read() {
    let w = world();
    let started = Instant::now();

    // Fail closed: before the audience indexes exist, a caller held to rules gets nothing.
    let (is_err, _, body) = tool(
        w.port,
        &w.token(Some("member"), false),
        "search",
        &json!({"query": "marker"}),
    );
    assert!(is_err && body.contains("not built yet"), "{body}");
    assert!(forbidden(Some("member")).iter().all(|m| !body.contains(m)));

    let report = w.build_audiences();
    // octo; dev; lead; member, stranger, the service and nobody share one; boss reads everything.
    assert_eq!(report.built.len(), 4, "{report:?}");
    assert!(report.built.iter().all(|a| a.files < report.whole_files));

    let mut leaks = Vec::new();
    let mut checked = 0;
    let callers: Vec<(Option<&str>, bool)> =
        USERS.iter().map(|u| (*u, false)).chain([(None, true)]).collect();
    for (login, service) in callers {
        let token = w.token(login, service);
        let reads_repo = service || w.host.can_read(login, "acme/mono");
        let who = if service {
            "service".to_string()
        } else {
            format!("{login:?}")
        };
        let never = forbidden(login);
        let mut found: Vec<&str> = Vec::new();
        for (name, args) in calls() {
            checked += 1;
            let (is_err, s, body) = tool(w.port, &token, name, &args);
            if let Some(m) = never.iter().find(|m| body.contains(*m)) {
                leaks.push(format!("{who} {name} {args}: contains {m}"));
            }
            if !reads_repo {
                if !is_err {
                    leaks.push(format!("{who} {name}: answered without access to the repository"));
                }
                continue;
            }
            if name == "search" && !is_err {
                for (_, _, m) in AREAS {
                    if body.contains(m) {
                        found.push(m);
                    }
                }
            }
            if name == "open"
                && let Some(path) = args["target"].as_str()
            {
                let ok = rule_allows(login, path);
                if ok == is_err {
                    leaks.push(format!(
                        "{who} open {path}: allowed {ok}, error {is_err}: {}",
                        &body[..body.len().min(200)]
                    ));
                }
            }
            // A citation into a path the caller may not read is checked as if the path did not exist.
            if name == "validate" {
                let path = AREAS
                    .iter()
                    .find(|(_, p, _)| args["text"].as_str().unwrap_or("").contains(p))
                    .map(|(_, p, _)| *p)
                    .unwrap_or("");
                let ok = rule_allows(if service { None } else { login }, path);
                let valid = body.contains("check out");
                let missing = body.contains("unknown_path");
                if ok != valid || ok == missing {
                    leaks.push(format!(
                        "{who} validate {path}: allowed {ok}, valid {valid}, missing {missing}"
                    ));
                }
            }
            if name == "history"
                && args.get("target").is_none()
                && !is_err
                && rule_allows(login, "secret/key.py")
                && !body.contains(MIXED_COMMIT)
            {
                leaks.push(format!(
                    "{who} history: the mixed commit is missing for a reader of both paths"
                ));
            }
            let _ = s;
        }
        // Parity the other way: each readable area's marker is found by search.
        if reads_repo {
            for (_, path, m) in AREAS {
                if rule_allows(if service { None } else { login }, path) && !found.contains(&m) {
                    leaks.push(format!("{who}: search never found {m}, which they may read"));
                }
            }
        }
    }
    // Other refs are not served to a caller held to rules.
    let (is_err, _, body) = tool(
        w.port,
        &w.token(Some("octo"), false),
        "search",
        &json!({"query": "marker", "ref": "worktree/default"}),
    );
    assert!(is_err && !body.contains("marker_secret_end"), "{body}");
    eprintln!(
        "path parity: {checked} tool calls, {} callers, {} audiences ({} files each at most, {} in the whole index) in {:?}; leaks {}",
        USERS.len() + 1,
        report.built.len(),
        report.built.iter().map(|a| a.files).max().unwrap_or(0),
        report.whole_files,
        started.elapsed(),
        leaks.len()
    );
    assert!(leaks.is_empty(), "{}", leaks.join("\n"));

    // A rules change applies at once: member is added to secret/ and sees nothing new until the
    // audience index exists, then sees it.
    let mut r = rules();
    r.rules[0].readers.insert("member".into());
    w.store.put_path_rules(&r).unwrap();
    let member = w.token(Some("member"), false);
    let (is_err, _, body) = tool(w.port, &member, "search", &json!({"query": "marker_secret_end"}));
    assert!(is_err && !body.contains("marker_secret_end"), "{body}");
    let rebuilt = w.build_audiences();
    assert!(!rebuilt.removed.is_empty(), "the old audiences' refs are dropped");
    let (is_err, _, body) = tool(w.port, &member, "search", &json!({"query": "marker_secret_end"}));
    assert!(!is_err && body.contains("secret/key.py"), "{body}");
}
