//! The pipeline's part in the fleet (BP-26) against the fake GitHub: bulk changes are indexed lexical
//! layer first with progress; the package catalogue follows each default-branch publish; backfill is
//! shed under backpressure while new commits are still indexed; the tenant's indexing quota defers
//! work; opening a pull request pre-warms query nodes.

mod fakehost;

use cerag_catalog::packages::Source;
use cerag_catalog::{Catalog, LayerState};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_server::bus::MemoryBus;
use cerag_server::fleet::bulk::{BulkJob, BulkKind};
use cerag_server::fleet::hotset::Warm;
use cerag_server::fleet::pressure::Level;
use cerag_server::fleet::quota::{QuotaConfig, Quotas};
use cerag_server::gateway::Gateway;
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions, Priority, Work};
use fakehost::{FakeHost, HostRepo, git, pull, pull_payload, push_payload, signed, write};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const SECRET: &str = "webhook-secret";
const REPO: &str = "github.com/acme/shop";

struct Env {
    _dir: tempfile::TempDir,
    host: FakeHost,
    repo: HostRepo,
    catalog: Arc<Catalog>,
    pipeline: Pipeline<cerag_cas::MemoryStore>,
    gateway: Arc<Gateway>,
    name: RepoName,
}

fn env(
    tweak: impl FnOnce(&mut PipelineOptions),
    wrap: impl FnOnce(Pipeline<cerag_cas::MemoryStore>) -> Pipeline<cerag_cas::MemoryStore>,
) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let repo = host.repo(
        dir.path(),
        "acme",
        "shop",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"shop-core\"\nversion = \"0.3.1\"\n",
            ),
            (
                "src/lib.rs",
                "pub fn checkout_total(cart: &[u64]) -> u64 {\n    cart.iter().sum()\n}\n",
            ),
        ],
    );
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("t".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    let gh: Arc<dyn Connector> = Arc::new(GitHub::new(cfg).unwrap());
    let bus = Arc::new(MemoryBus::new());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    tweak(&mut opts);
    let pipeline = wrap(
        Pipeline::new(
            bus.clone(),
            vec![gh.clone()],
            catalog.clone(),
            Arc::new(cerag_cas::MemoryStore::default()),
            Arc::new(MemoryNotifier::default()),
            opts,
        )
        .unwrap(),
    );
    let gateway = Gateway::new(vec![gh], bus);
    Env {
        _dir: dir,
        host,
        repo,
        catalog,
        pipeline,
        gateway,
        name: RepoName::new("github.com", "acme", "shop"),
    }
}

impl Env {
    fn deliver(&self, event: &str, id: &str, payload: &serde_json::Value) {
        let bytes = serde_json::to_vec(payload).unwrap();
        let (s, j) = self
            .gateway
            .receive("github.com", &signed(SECRET, event, id, &bytes), &bytes);
        assert_eq!(s.as_u16(), 202, "{j}");
    }

    /// Commits whatever is in the working clone and delivers the push.
    fn push(&self, id: &str) -> String {
        let before = self.repo.rev("main");
        let after = self.repo.commit_and_push("main", id);
        self.deliver("push", id, &push_payload("acme", "shop", "main", &before, &after));
        after
    }

    fn drain(&self) {
        self.pipeline.drain(Duration::from_millis(200)).unwrap();
    }

    fn head(&self) -> Option<cerag_catalog::GenerationRecord> {
        let s = self.catalog.resolve(REPO, "HEAD").unwrap()?;
        self.catalog.generation(&s.generation).unwrap()
    }
}

#[test]
fn a_bulk_change_is_indexed_lexical_layer_first_with_progress() {
    let e = env(|o| o.bulk.min_files = 50, |p| p);
    for i in 0..80 {
        write(
            &e.repo.work,
            &format!("src/mods/m{i:02}.rs"),
            &format!("pub fn f{i}() -> u32 {{ {i} }}\n"),
        );
    }
    e.push("add");
    e.drain();
    assert_eq!(
        e.pipeline.stats.bulk_jobs.load(Ordering::Relaxed),
        0,
        "the first index is not a change"
    );
    // Everything moves: a mass rename.
    git(&e.repo.work, &["mv", "src/mods", "src/moved"]);
    let renamed = e.push("rename");
    e.drain();
    assert_eq!(e.pipeline.stats.bulk_jobs.load(Ordering::Relaxed), 1);
    let job: BulkJob = serde_json::from_str(
        &e.catalog
            .meta(REPO, &cerag_server::fleet::bulk::key(&renamed))
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(job.kind, BulkKind::MassRename);
    assert_eq!(job.phase, "done");
    assert_eq!(job.diff.renamed, 80);
    assert!(job.lexical_ms.unwrap() <= job.done_ms.unwrap());
    // The ref moved twice for the commit: lexical layer first (graph pending), then complete.
    let h = e.catalog.history(REPO, "HEAD").unwrap();
    let last: Vec<_> = h[h.len() - 2..]
        .iter()
        .map(|m| e.catalog.generation(&m.to).unwrap().unwrap())
        .collect();
    assert!(last.iter().all(|g| g.commit == renamed));
    assert_eq!(last[0].layers["graph"], LayerState::Pending);
    assert!(!last[0].indexes.contains_key("graph"));
    assert_eq!(last[1].layers["graph"], LayerState::Ready);
    assert_eq!(
        last[0].indexes["lexical"], last[1].indexes["lexical"],
        "the shards are reused"
    );
    // An ordinary commit afterwards is not bulk.
    write(
        &e.repo.work,
        "src/lib.rs",
        "pub fn checkout_total() -> u64 { 0 }\n",
    );
    e.push("small");
    e.drain();
    assert_eq!(e.pipeline.stats.bulk_jobs.load(Ordering::Relaxed), 1);
}

#[test]
fn the_package_catalogue_follows_the_default_branch() {
    let e = env(|_| {}, |p| p);
    e.push("first");
    e.drain();
    let head = e.head().unwrap();
    let pkgs = e.catalog.repo_packages(REPO).unwrap();
    assert_eq!(pkgs.len(), 1, "{pkgs:?}");
    assert_eq!(
        (
            pkgs[0].ecosystem.as_str(),
            pkgs[0].name.as_str(),
            pkgs[0].version.as_str(),
            pkgs[0].source
        ),
        ("cargo", "shop_core", "0.3.1", Source::Manifest)
    );
    assert_eq!(pkgs[0].generation.as_deref(), Some(head.id.as_str()));
    // A release bumps the version: the catalogue follows.
    write(
        &e.repo.work,
        "Cargo.toml",
        "[package]\nname = \"shop-core\"\nversion = \"0.4.0\"\n",
    );
    e.push("release");
    e.drain();
    let pkgs = e.catalog.packages("cargo", "shop_core").unwrap();
    assert_eq!(pkgs.len(), 1);
    assert_eq!(pkgs[0].version, "0.4.0");
    assert!(e.pipeline.stats.packages_synced.load(Ordering::Relaxed) >= 2);
}

#[test]
fn backfill_is_shed_under_backpressure_but_new_commits_are_indexed() {
    let e = env(
        |o| {
            // Any queued work at all sheds backfill.
            o.backpressure.shed_backfill = (0, 1_000_000);
        },
        |p| p,
    );
    // A reconciliation (backfill) and a push (default branch) wait together.
    e.pipeline
        .enqueue(
            Priority::Backfill,
            &Work::Reconcile {
                repo: e.name.clone(),
                observed_ms: 1,
            },
        )
        .unwrap();
    let c = e.push("first");
    e.drain();
    assert_eq!(e.head().unwrap().commit, c, "lexical freshness is protected");
    assert!(e.pipeline.stats.shed.load(Ordering::Relaxed) >= 1);
    assert_eq!(e.pipeline.pressure(), Level::ShedBackfill);
}

#[test]
fn the_indexing_quota_defers_work() {
    let quotas = Arc::new(Quotas::new(QuotaConfig {
        tenant_index_per_min: 1,
        ..Default::default()
    }));
    let e = env(|_| {}, |p| p.with_quotas("acme", quotas.clone()));
    e.push("one");
    e.drain();
    assert!(e.head().is_some());
    write(&e.repo.work, "src/lib.rs", "pub fn other() {}\n");
    let second = e.push("two");
    e.drain();
    assert!(e.pipeline.stats.throttled.load(Ordering::Relaxed) >= 1);
    assert_ne!(
        e.head().unwrap().commit,
        second,
        "deferred, not dropped: it runs when tokens refill"
    );
}

#[test]
fn opening_a_pull_request_prewarms() {
    let warmed: Arc<Mutex<Vec<Warm>>> = Arc::default();
    let w = warmed.clone();
    let e = env(
        |_| {},
        move |p| p.with_prewarm(Arc::new(move |ev: &Warm| w.lock().unwrap().push(ev.clone()))),
    );
    e.push("base");
    e.drain();
    git(&e.repo.work, &["checkout", "-q", "-B", "feature", "main"]);
    write(&e.repo.work, "src/feature.rs", "pub fn feature() {}\n");
    let head = e.repo.commit_and_push("feature", "feature");
    git(&e.repo.work, &["checkout", "-q", "main"]);
    e.repo.set_pull_ref(7, &head);
    let base = e.repo.rev("main");
    e.host.set_pull(
        7,
        pull(
            7,
            "open",
            ("feature", &head),
            ("main", &base),
            "A feature.",
            "2026-11-17T10:00:00Z",
        ),
        vec!["src/feature.rs".into()],
    );
    e.deliver(
        "pull_request",
        "pr-7",
        &pull_payload("acme", "shop", "opened", 7, &head, "main"),
    );
    e.drain();
    let got = warmed.lock().unwrap().clone();
    assert_eq!(
        got,
        [Warm::PullRequest {
            repo: REPO.into(),
            number: 7
        }]
    );
}
