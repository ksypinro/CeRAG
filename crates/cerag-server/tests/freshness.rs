//! Freshness (BP-23 exit criteria, INC-006): time from a push webhook reaching the gateway to the new
//! commit being queryable, for commits touching up to 500 files; and from a pull-request webhook to its
//! overlay. The pipeline runs as it does in production: the gateway over HTTP, the router and the
//! workers on their own threads, the default 2-second coalescing window.
//!
//! - `freshness_small` (always): 50-file commits, in process.
//! - `freshness_500_files_in_process` (ignored; run with `--ignored --release`): 500-file commits on
//!   the in-process bus, SQLite and an in-memory store.
//! - `freshness_500_files_on_the_server_stack` (ignored; needs `CERAG_TEST_NATS`,
//!   `CERAG_TEST_POSTGRES`, `CERAG_TEST_S3` and `CERAG_TEST_CA`): JetStream, Postgres and encrypted
//!   MinIO over TLS.
//!
//! The repositories are synthetic (Python modules); the pilot repositories are D12.

mod fakehost;

use cerag_cas::SegmentStore;
use cerag_catalog::{CatalogStore, pull_request_ref};
use cerag_connectors::Connector;
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_server::bus::{Bus, MemoryBus};
use cerag_server::gateway::Gateway;
use cerag_server::pipeline::{LogNotifier, Pipeline, PipelineOptions};
use fakehost::{FakeHost, HostRepo, git, pull, pull_payload, push_payload, signed, write};
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

const SECRET: &str = "s";

fn module(i: usize, version: usize) -> String {
    format!(
        "\"\"\"Module {i}.\"\"\"\n\nfrom pkg import base\n\n\nclass Handler{i}(base.Handler):\n    def handle(self, request):\n        return self.respond(request, {version})\n\n\ndef helper_{i}(x):\n    return x * {version} + {i}\n"
    )
}

fn post(
    addr: std::net::SocketAddr,
    path: &str,
    headers: &std::collections::BTreeMap<String, String>,
    body: &[u8],
) -> u16 {
    let mut s = std::net::TcpStream::connect(addr).unwrap();
    let mut req = format!(
        "POST {path} HTTP/1.0\r\nHost: {addr}\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).unwrap();
    s.write_all(body).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0)
}

fn percentile(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i]
}

struct Run {
    push: Vec<f64>,
    overlay: Vec<f64>,
}

fn measure<S: SegmentStore + 'static>(
    bus: Arc<dyn Bus>,
    catalog: Arc<dyn CatalogStore>,
    store: Arc<S>,
    files: usize,
    changed: usize,
    rounds: usize,
) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let owned: Vec<(String, String)> = (0..files)
        .map(|i| (format!("pkg/m{:04}.py", i), module(i, 0)))
        .collect();
    let refs: Vec<(&str, &str)> = owned.iter().map(|(p, b)| (p.as_str(), b.as_str())).collect();
    // A unique owner per run, so runs sharing a catalogue do not collide.
    let owner = format!("acme{}x{}", std::process::id(), rand_suffix());
    let repo: HostRepo = host.repo(dir.path(), &owner, "big", &refs);
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("t".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    let gh: Arc<dyn Connector> = Arc::new(GitHub::new(cfg).unwrap());
    let opts = PipelineOptions::new(dir.path().join("mirrors"));
    let pipeline = Arc::new(
        Pipeline::new(
            bus.clone(),
            vec![gh.clone()],
            catalog.clone(),
            store,
            Arc::new(LogNotifier),
            opts,
        )
        .unwrap(),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let workers = pipeline.run(stop.clone());
    // The gateway over HTTP.
    let gateway = Gateway::new(vec![gh], bus);
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0")).unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    rt.spawn(gateway.serve(listener, async {
        let _ = rx.await;
    }));
    let name = format!("github.com/{owner}/big");
    let head_of = |r: &str| -> Option<String> {
        let s = catalog.resolve(&name, r).ok()??;
        Some(catalog.generation(&s.generation).ok()??.commit)
    };
    let wait_for = |r: &str, commit: &str| -> f64 {
        let t = Instant::now();
        while head_of(r).as_deref() != Some(commit) {
            assert!(
                t.elapsed() < Duration::from_secs(600),
                "{r} never reached {commit}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
        t.elapsed().as_secs_f64()
    };
    // The first index of the repository (not measured: initial ingest, not freshness).
    let c0 = repo.rev("main");
    let body = serde_json::to_vec(&push_payload(&owner, "big", "main", &"0".repeat(40), &c0)).unwrap();
    assert_eq!(
        post(
            addr,
            "/webhooks/github.com",
            &signed(SECRET, "push", "init", &body),
            &body
        ),
        202
    );
    wait_for("HEAD", &c0);
    let mut push = Vec::new();
    let mut before = c0;
    for round in 1..=rounds {
        for i in 0..changed {
            let f = (round * 37 + i) % files;
            write(&repo.work, &format!("pkg/m{f:04}.py"), &module(f, round));
        }
        let after = repo.commit_and_push("main", &format!("round {round}"));
        let body = serde_json::to_vec(&push_payload(&owner, "big", "main", &before, &after)).unwrap();
        let sent = Instant::now();
        assert_eq!(
            post(
                addr,
                "/webhooks/github.com",
                &signed(SECRET, "push", &format!("p{round}"), &body),
                &body
            ),
            202
        );
        wait_for("HEAD", &after);
        push.push(sent.elapsed().as_secs_f64());
        before = after;
    }
    // Pull-request overlays.
    let mut overlay = Vec::new();
    for n in 1..=rounds.min(3) as u64 {
        git(&repo.work, &["checkout", "-q", "-B", &format!("pr{n}"), "main"]);
        for i in 0..changed.min(50) {
            write(
                &repo.work,
                &format!("pkg/m{i:04}.py"),
                &module(i, 1000 + n as usize),
            );
        }
        let head = repo.commit_and_push(&format!("pr{n}"), "pr");
        git(&repo.work, &["checkout", "-q", "main"]);
        repo.set_pull_ref(n, &head);
        host.set_pull(
            n,
            pull(
                n,
                "open",
                (&format!("pr{n}"), &head),
                ("main", &before),
                "",
                "2026-11-16T10:00:00Z",
            ),
            Vec::new(),
        );
        let body = serde_json::to_vec(&pull_payload(&owner, "big", "opened", n, &head, "main")).unwrap();
        let sent = Instant::now();
        assert_eq!(
            post(
                addr,
                "/webhooks/github.com",
                &signed(SECRET, "pull_request", &format!("pr{n}"), &body),
                &body
            ),
            202
        );
        wait_for(&pull_request_ref(n), &head);
        overlay.push(sent.elapsed().as_secs_f64());
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = tx.send(());
    for w in workers {
        let _ = w.join();
    }
    Run { push, overlay }
}

fn rand_suffix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64
        % 1_000_000
}

fn report(label: &str, mut r: Run) -> (f64, f64, f64) {
    let (p50, p95) = (percentile(&mut r.push, 0.5), percentile(&mut r.push, 0.95));
    let ov = percentile(&mut r.overlay, 0.95);
    eprintln!(
        "{label}: push to queryable p50 {p50:.2} s, p95 {p95:.2} s over {} commits; pull-request overlay p95 {ov:.2} s over {}",
        r.push.len(),
        r.overlay.len()
    );
    (p50, p95, ov)
}

fn in_process(files: usize, changed: usize, rounds: usize) -> Run {
    measure(
        Arc::new(MemoryBus::new()),
        Arc::new(cerag_catalog::Catalog::in_memory().unwrap()),
        Arc::new(cerag_cas::MemoryStore::default()),
        files,
        changed,
        rounds,
    )
}

#[test]
fn freshness_small() {
    let (_, p95, ov) = report("50-file commits, in process", in_process(200, 50, 3));
    assert!(p95 < 60.0 && ov < 120.0);
}

#[test]
#[ignore = "measurement: run with --ignored --release"]
fn freshness_500_files_in_process() {
    let (p50, p95, ov) = report("500-file commits, in process", in_process(2_000, 500, 10));
    assert!(p95 < 60.0, "p95 {p95}");
    assert!(ov < 120.0, "overlay {ov}");
    let _ = p50;
}

#[test]
#[ignore = "measurement: needs NATS, Postgres and MinIO (deploy/compose)"]
fn freshness_500_files_on_the_server_stack() {
    use cerag_server::cache::CachedStore;
    use cerag_server::crypt::{DataKey, EncryptedStore, FileKeys, LocalKms};
    use cerag_server::s3::{S3, S3Config, S3Store};
    let (Ok(nats), Ok(pg), Ok(s3spec)) = (
        std::env::var("CERAG_TEST_NATS"),
        std::env::var("CERAG_TEST_POSTGRES"),
        std::env::var("CERAG_TEST_S3"),
    ) else {
        eprintln!("skipped: set CERAG_TEST_NATS, CERAG_TEST_POSTGRES and CERAG_TEST_S3");
        return;
    };
    let p: Vec<&str> = s3spec.split(',').collect();
    let tenant = format!("fresh{}", rand_suffix());
    let catalog = Arc::new(
        cerag_server::pg::PgCatalog::connect(
            &pg,
            &cerag_server::pg::Tenant {
                name: tenant.clone(),
                kms_key_ref: "kek-1".into(),
                region: "local".into(),
            },
        )
        .unwrap(),
    );
    let dir = tempfile::tempdir().unwrap();
    let s3 = S3::new(S3Config {
        endpoint: p[0].into(),
        region: "us-east-1".into(),
        bucket: p[3].into(),
        access_key: p[1].into(),
        secret_key: p[2].into(),
        ca_file: std::env::var_os("CERAG_TEST_CA").map(Into::into),
        ..Default::default()
    })
    .unwrap();
    s3.ensure_bucket().unwrap();
    let key = DataKey::load_or_create(
        &LocalKms::new(dir.path().join("kms")),
        "kek-1",
        catalog.tenant_id(),
        &FileKeys(dir.path().join("keys")),
    )
    .unwrap();
    let store = Arc::new(EncryptedStore::new(
        CachedStore::new(
            S3Store::new(s3, catalog.tenant_id()),
            dir.path().join("cache"),
            4 << 30,
        )
        .unwrap(),
        key,
    ));
    let js = cerag_server::jetstream::JetStream::connect(&nats).unwrap();
    // Fresh streams for the run.
    let _ = js.delete_stream(cerag_server::pipeline::EVENTS);
    let _ = js.delete_stream(cerag_server::pipeline::WORK);
    let run = measure(Arc::new(js), catalog.clone(), store, 2_000, 500, 10);
    let (_, p95, ov) = report("500-file commits, JetStream + Postgres + MinIO over TLS", run);
    catalog.purge().unwrap();
    assert!(p95 < 60.0, "p95 {p95}");
    assert!(ov < 120.0, "overlay {ov}");
}
