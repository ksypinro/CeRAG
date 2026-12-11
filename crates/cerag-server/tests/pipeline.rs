//! The event pipeline end to end (BP-23) against a fake GitHub backed by real Git repositories:
//! webhooks through the gateway, the router and the workers on the in-process bus; duplicates,
//! reordering and gaps; coalescing; pull-request overlays and their cap; artefacts; secret reports;
//! conditional requests, rate limits and App tokens.
//!
//! The webhook streams are built here from GitHub's documented payload shapes; no App is installed on
//! a real host during development, so none were recorded from one.

mod fakehost;

use cerag_catalog::{Catalog, GenerationKind, pull_request_ref};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_server::bus::MemoryBus;
use cerag_server::gateway::Gateway;
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions, Priority, Work};
use fakehost::{FakeHost, HostRepo, git, pull, pull_payload, push_payload, signed, write};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

const SECRET: &str = "webhook-secret";
const ZERO: &str = "0000000000000000000000000000000000000000";

struct Env {
    dir: tempfile::TempDir,
    host: FakeHost,
    repo: HostRepo,
    catalog: Arc<Catalog>,
    pipeline: Pipeline<cerag_cas::MemoryStore>,
    gateway: Arc<Gateway>,
    notifier: Arc<MemoryNotifier>,
    name: RepoName,
}

fn connector(host: &FakeHost) -> GitHub {
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("test-token".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    GitHub::new(cfg).unwrap()
}

fn env_with(tweak: impl FnOnce(&mut PipelineOptions)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let repo = host.repo(
        dir.path(),
        "acme",
        "shop",
        &[
            (
                "app/main.py",
                "from app.util import helper\n\n\ndef main():\n    return helper()\n",
            ),
            ("app/util.py", "def helper():\n    return 1\n"),
        ],
    );
    let gh: Arc<dyn Connector> = Arc::new(connector(&host));
    let bus = Arc::new(MemoryBus::new());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let notifier = Arc::new(MemoryNotifier::default());
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    tweak(&mut opts);
    let pipeline = Pipeline::new(
        bus.clone(),
        vec![gh.clone()],
        catalog.clone(),
        Arc::new(cerag_cas::MemoryStore::default()),
        notifier.clone(),
        opts,
    )
    .unwrap();
    let gateway = Gateway::new(vec![gh], bus);
    Env {
        dir,
        host,
        repo,
        catalog,
        pipeline,
        gateway,
        notifier,
        name: RepoName::new("github.com", "acme", "shop"),
    }
}

fn env() -> Env {
    env_with(|_| {})
}

impl Env {
    fn deliver(&self, event: &str, id: &str, payload: &serde_json::Value) -> serde_json::Value {
        let body = serde_json::to_vec(payload).unwrap();
        let (status, json) = self
            .gateway
            .receive("github.com", &signed(SECRET, event, id, &body), &body);
        assert_eq!(status.as_u16(), 202, "{json}");
        json
    }

    fn drain(&self) {
        self.pipeline.drain(Duration::from_millis(300)).unwrap();
    }

    fn head_commit(&self, r: &str) -> Option<String> {
        let s = self.catalog.resolve("github.com/acme/shop", r).unwrap()?;
        Some(self.catalog.generation(&s.generation).unwrap().unwrap().commit)
    }
}

#[test]
fn a_push_webhook_indexes_the_new_head() {
    let e = env();
    write(&e.repo.work, "app/util.py", "def helper():\n    return 2\n");
    let before = e.repo.rev("main");
    let after = e.repo.commit_and_push("main", "two");
    let r = e.deliver(
        "push",
        "d-1",
        &push_payload("acme", "shop", "main", &before, &after),
    );
    assert_eq!(r["events"], 1);
    e.drain();
    assert_eq!(e.head_commit("HEAD").as_deref(), Some(after.as_str()));
    assert_eq!(e.pipeline.stats.indexed.load(Ordering::Relaxed), 1);
    // Pushes to branches other than the default are not indexed by default.
    write(&e.repo.work, "app/x.py", "X = 1\n");
    let side = e.repo.commit_and_push("feature", "side");
    e.deliver(
        "push",
        "d-2",
        &push_payload("acme", "shop", "feature", ZERO, &side),
    );
    e.drain();
    assert_eq!(e.head_commit("refs/heads/feature"), None);
}

#[test]
fn duplicates_reordering_and_gaps_are_harmless() {
    let e = env();
    let c0 = e.repo.rev("main");
    let mut commits = vec![c0.clone()];
    for i in 1..=4 {
        write(
            &e.repo.work,
            "app/util.py",
            &format!("def helper():\n    return {i}\n"),
        );
        commits.push(e.repo.commit_and_push("main", &format!("c{i}")));
    }
    let p = |i: usize| push_payload("acme", "shop", "main", &commits[i - 1], &commits[i]);
    // The recorded stream: c1; c3 before c2; c2 twice; c4 never delivered (a lost webhook).
    e.deliver("push", "d-1", &p(1));
    e.deliver("push", "d-3", &p(3));
    e.deliver("push", "d-2", &p(2));
    let dup = e.deliver("push", "d-2", &p(2));
    assert_eq!(dup["duplicate"], true, "the gateway drops a redelivered webhook");
    e.drain();
    // The host is at c4 already, so every delivered push is superseded: nothing older is published.
    assert_eq!(e.pipeline.stats.indexed.load(Ordering::Relaxed), 0);
    assert_eq!(e.head_commit("HEAD"), None);
    // Reconciliation catches the lost webhook.
    let detected_at = std::time::Instant::now();
    let queued = e.pipeline.reconcile(&e.name).unwrap();
    assert!(queued >= 1);
    e.drain();
    assert_eq!(e.head_commit("HEAD").as_deref(), Some(commits[4].as_str()));
    eprintln!(
        "lost webhook recovered in {:?} from reconciliation start",
        detected_at.elapsed()
    );
    assert_eq!(e.gateway.stats.duplicates.load(Ordering::Relaxed), 1);
    // A second reconciliation finds nothing to do.
    assert_eq!(e.pipeline.reconcile(&e.name).unwrap(), 0);
}

#[test]
fn pushes_within_the_window_coalesce_to_the_newest() {
    let e = env_with(|o| o.coalesce = Duration::from_millis(400));
    let c0 = e.repo.rev("main");
    write(&e.repo.work, "app/util.py", "def helper():\n    return 10\n");
    let c1 = e.repo.commit_and_push("main", "c1");
    e.deliver("push", "d-1", &push_payload("acme", "shop", "main", &c0, &c1));
    write(&e.repo.work, "app/util.py", "def helper():\n    return 11\n");
    let c2 = e.repo.commit_and_push("main", "c2");
    e.deliver("push", "d-2", &push_payload("acme", "shop", "main", &c1, &c2));
    e.pipeline.drain(Duration::from_millis(900)).unwrap();
    assert_eq!(e.head_commit("HEAD").as_deref(), Some(c2.as_str()));
    assert_eq!(
        e.pipeline.stats.indexed.load(Ordering::Relaxed),
        1,
        "only the newest head"
    );
    assert_eq!(e.pipeline.stats.superseded.load(Ordering::Relaxed), 1);
    // The intermediate commit's history is in the mirror.
    let mirror = cerag_git::Repo::open(e.pipeline.mirror_path(&e.name)).unwrap();
    assert!(mirror.has_commit(&c1));
}

fn open_pull(e: &Env, number: u64, branch: &str, file: &str, delivery: &str) -> String {
    git(&e.repo.work, &["checkout", "-q", "-B", branch, "main"]);
    write(&e.repo.work, file, "def feature():\n    return 'new'\n");
    let head = e.repo.commit_and_push(branch, &format!("feature {number}"));
    git(&e.repo.work, &["checkout", "-q", "main"]);
    e.repo.set_pull_ref(number, &head);
    let base = e.repo.rev("main");
    e.host.set_pull(
        number,
        pull(
            number,
            "open",
            (branch, &head),
            ("main", &base),
            "Adds a feature.",
            "2026-11-16T10:00:00Z",
        ),
        vec![file.to_string()],
    );
    e.deliver(
        "pull_request",
        delivery,
        &pull_payload("acme", "shop", "opened", number, &head, "main"),
    );
    head
}

#[test]
fn pull_request_overlays_follow_the_pull_request() {
    let e = env();
    let head = open_pull(&e, 7, "feature", "app/feature.py", "pr-1");
    e.drain();
    let ov = e
        .catalog
        .resolve("github.com/acme/shop", &pull_request_ref(7))
        .unwrap()
        .unwrap();
    let g = e.catalog.generation(&ov.generation).unwrap().unwrap();
    assert_eq!(g.kind, GenerationKind::Overlay);
    assert_eq!(g.commit, head);
    // Built over the merge base's generation, which was indexed first.
    let base_gen = e.catalog.generation(g.base.as_ref().unwrap()).unwrap().unwrap();
    assert_eq!(base_gen.commit, e.repo.rev("main"));
    let files: Vec<String> = cerag_catalog::manifest::files(e.pipeline.store().as_ref(), &g.root().unwrap())
        .unwrap()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(files, ["app/feature.py", "app/main.py", "app/util.py"]);
    // The pull request is also an artefact.
    let a = e
        .catalog
        .artefact(
            "github.com/acme/shop",
            cerag_catalog::ArtefactKind::PullRequest,
            7,
        )
        .unwrap()
        .unwrap();
    assert_eq!(a.changed_files, vec!["app/feature.py"]);
    // An update moves the overlay to the new head.
    git(&e.repo.work, &["checkout", "-q", "feature"]);
    write(
        &e.repo.work,
        "app/feature.py",
        "def feature():\n    return 'newer'\n",
    );
    let head2 = e.repo.commit_and_push("feature", "more");
    git(&e.repo.work, &["checkout", "-q", "main"]);
    e.repo.set_pull_ref(7, &head2);
    e.deliver(
        "pull_request",
        "pr-2",
        &pull_payload("acme", "shop", "synchronize", 7, &head2, "main"),
    );
    e.drain();
    assert_eq!(
        e.head_commit(&pull_request_ref(7)).as_deref(),
        Some(head2.as_str())
    );
    // Closing expires the overlay.
    e.deliver(
        "pull_request",
        "pr-3",
        &pull_payload("acme", "shop", "closed", 7, &head2, "main"),
    );
    e.drain();
    assert_eq!(e.head_commit(&pull_request_ref(7)), None);
    assert_eq!(e.head_commit("pull/7/base"), None);
}

#[test]
fn live_overlays_are_capped_least_recently_updated_first() {
    let e = env_with(|o| o.max_overlays = 2);
    for (n, d) in [(1u64, "a"), (2, "b"), (3, "c")] {
        open_pull(
            &e,
            n,
            &format!("f{n}"),
            &format!("app/f{n}.py"),
            &format!("pr-{d}"),
        );
        e.drain();
        std::thread::sleep(Duration::from_millis(1100));
    }
    assert_eq!(
        e.head_commit(&pull_request_ref(1)),
        None,
        "the oldest was evicted"
    );
    assert!(e.head_commit(&pull_request_ref(2)).is_some());
    assert!(e.head_commit(&pull_request_ref(3)).is_some());
    assert_eq!(e.pipeline.stats.evicted.load(Ordering::Relaxed), 1);
}

#[test]
fn issues_and_comments_become_labelled_artefacts() {
    let e = env();
    let long = "x".repeat(70 * 1024);
    e.host.set_issue(
        3,
        fakehost::issue(
            3,
            "Checkout times out",
            &format!("Steps to reproduce.\n{long}"),
            "NONE",
            "2026-11-16T09:00:00Z",
        ),
    );
    e.host.add_comment(
        3,
        fakehost::comment(
            901,
            "maintainer",
            "MEMBER",
            "Reproduced on main.",
            "2026-11-16T09:30:00Z",
        ),
    );
    e.deliver(
        "issues",
        "i-1",
        &json!({"action": "opened", "issue": {"number": 3}, "repository": {"full_name": "acme/shop"}}),
    );
    e.deliver(
        "issue_comment",
        "i-2",
        &json!({"action": "created", "issue": {"number": 3}, "repository": {"full_name": "acme/shop"}}),
    );
    e.drain();
    let a = e
        .catalog
        .artefact("github.com/acme/shop", cerag_catalog::ArtefactKind::Issue, 3)
        .unwrap()
        .unwrap();
    assert_eq!(a.entries.len(), 2);
    assert_eq!(a.entries[0].trust, cerag_core::trust::TrustClass::External);
    assert_eq!(a.entries[1].trust, cerag_core::trust::TrustClass::UnreviewedRepo);
    assert!(
        a.entries[0].truncated_from.is_some(),
        "capped and marked (ING-046)"
    );
    let hits = e
        .catalog
        .search_artefacts(
            "github.com/acme/shop",
            &cerag_catalog::ArtefactQuery {
                text: "checkout reproduced".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(hits.len(), 1);
    // An older version delivered late does not roll the artefact back.
    let mut stale = a.clone();
    stale.updated_at -= 100;
    stale.title = "stale".into();
    assert!(!e.catalog.put_artefact(&stale).unwrap());
}

#[test]
fn secrets_in_new_files_are_reported_without_their_values() {
    let e = env();
    let before = e.repo.rev("main");
    let key = format!("AKIA{}", "QWERTYUIOPASDFGH");
    write(
        &e.repo.work,
        "config/settings.py",
        &format!("AWS_ACCESS_KEY_ID = \"{key}\"\n"),
    );
    let after = e.repo.commit_and_push("main", "config");
    e.deliver(
        "push",
        "s-1",
        &push_payload("acme", "shop", "main", &before, &after),
    );
    e.drain();
    let reports = e.notifier.0.lock().unwrap().clone();
    assert!(!reports.is_empty(), "a finding was reported");
    assert!(
        reports
            .iter()
            .all(|r| r.path == "config/settings.py" && r.line == 1)
    );
    assert!(!serde_json::to_string(&reports).unwrap().contains(&key));
}

#[test]
fn conditional_requests_paging_and_rate_limits() {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let r = host.repo(dir.path(), "acme", "shop", &[("a.txt", "a")]);
    for b in ["b1", "b2", "b3", "b4"] {
        r.commit_and_push(b, b);
    }
    let mut gh = connector(&host);
    gh.http().max_wait = Duration::from_secs(5);
    let name = RepoName::new("github.com", "acme", "shop");
    // Five branches, two a page: three requests, following Link headers.
    assert_eq!(gh.refs(&name).unwrap().len(), 5);
    let first = host.requests.load(Ordering::Relaxed);
    assert_eq!(first, 3);
    // Unchanged: answered 304 from the cache.
    assert_eq!(gh.refs(&name).unwrap().len(), 5);
    assert_eq!(host.not_modified.load(Ordering::Relaxed), 3);
    // Rate limited: waits for the reset, then succeeds.
    host.rate_limit_next.store(true, Ordering::Relaxed);
    assert_eq!(gh.default_branch(&name).unwrap(), "main");
    assert_eq!(gh.stats().rate_limited, 1);
    // Past the client's patience, the caller is told to reschedule.
    gh.http().max_wait = Duration::ZERO;
    host.rate_limit_next.store(true, Ordering::Relaxed);
    assert!(matches!(
        gh.default_branch(&RepoName::new("github.com", "acme", "other")),
        Err(cerag_connectors::ConnectorError::RateLimited { .. })
    ));
}

#[test]
fn github_app_tokens_are_signed_exchanged_and_cached() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("app.pem");
    let ok = std::process::Command::new("openssl")
        .args(["genrsa", "-traditional", "-out"])
        .arg(&key)
        .arg("2048")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
        || std::process::Command::new("openssl")
            .args(["genrsa", "-out"])
            .arg(&key)
            .arg("2048")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
    if !ok {
        eprintln!("skipped: openssl is not installed");
        return;
    }
    let pem = std::fs::read_to_string(&key).unwrap();
    // The token verifies with the App's public key.
    let jwt = cerag_connectors::github::app_jwt(42, &pem, 1_800_000_000).unwrap();
    let parts: Vec<&str> = jwt.split('.').collect();
    assert_eq!(parts.len(), 3);
    let pubkey = std::process::Command::new("openssl")
        .args(["rsa", "-pubout", "-outform", "DER", "-RSAPublicKey_out", "-in"])
        .arg(&key)
        .output()
        .unwrap()
        .stdout;
    let b64 = |s: &str| -> Vec<u8> {
        let mut t = s.replace('-', "+").replace('_', "/");
        while !t.len().is_multiple_of(4) {
            t.push('=');
        }
        decode_b64(&t)
    };
    let pk = ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, pubkey);
    pk.verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &b64(parts[2]))
        .expect("signature verifies");
    let claims: serde_json::Value = serde_json::from_slice(&b64(parts[1])).unwrap();
    assert_eq!(claims["iss"], "42");
    assert_eq!(
        claims["exp"].as_u64().unwrap() - claims["iat"].as_u64().unwrap(),
        600
    );
    // Exchanged once for an installation token, then reused.
    let host = FakeHost::start(dir.path());
    host.repo(dir.path(), "acme", "shop", &[("a.txt", "a")]);
    let mut cfg = GitHubConfig::github_com(GitHubAuth::App {
        app_id: 42,
        installation_id: 7,
        private_key_pem: pem,
    });
    cfg.api = host.api.clone();
    let gh = GitHub::new(cfg).unwrap();
    let name = RepoName::new("github.com", "acme", "shop");
    gh.refs(&name).unwrap();
    gh.default_branch(&name).unwrap();
    let exchanges = host
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|p| p.contains("access_tokens"))
        .count();
    assert_eq!(exchanges, 1);
}

fn decode_b64(s: &str) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::new();
    let mut buf = 0u32;
    let mut bits = 0;
    for c in s.bytes().filter(|c| *c != b'=') {
        let v = alphabet.iter().position(|a| *a == c).unwrap() as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

#[test]
fn unsigned_or_unknown_webhooks_are_refused() {
    let e = env();
    let body = br#"{"zen":"hi"}"#;
    let mut h = signed("wrong-secret", "ping", "x-1", body);
    let (status, _) = e.gateway.receive("github.com", &h, body);
    assert_eq!(status.as_u16(), 401);
    h = signed(SECRET, "ping", "x-1", body);
    assert_eq!(e.gateway.receive("gitlab.example.com", &h, body).0.as_u16(), 404);
    assert_eq!(e.gateway.receive("github.com", &h, body).0.as_u16(), 202);
    assert_eq!(e.gateway.stats.refused.load(Ordering::Relaxed), 1);
}

#[test]
fn interactive_requests_jump_the_queue() {
    let e = env();
    // Backfill work waits while interactive work runs first.
    e.pipeline
        .enqueue(
            Priority::Backfill,
            &Work::Reconcile {
                repo: e.name.clone(),
                observed_ms: 0,
            },
        )
        .unwrap();
    let head = e.repo.rev("main");
    e.pipeline
        .enqueue(
            Priority::Interactive,
            &Work::Fetch {
                repo: e.name.clone(),
                then: vec![Work::Index {
                    repo: e.name.clone(),
                    ref_name: "HEAD".into(),
                    host_ref: "refs/heads/main".into(),
                    commit: head.clone(),
                    observed_ms: 0,
                }],
            },
        )
        .unwrap();
    assert_eq!(
        e.pipeline
            .work_once(Priority::Interactive, 8, Duration::ZERO)
            .unwrap(),
        1
    );
    assert_eq!(
        e.pipeline
            .work_once(Priority::Interactive, 8, Duration::ZERO)
            .unwrap(),
        1
    );
    assert_eq!(e.head_commit("HEAD").as_deref(), Some(head.as_str()));
    let _ = &e.dir;
}
