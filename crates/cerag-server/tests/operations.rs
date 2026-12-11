//! Operating the pipeline (BP-25) against the fake GitHub: a paused repository falls behind and
//! raises freshness alarms within the thresholds, then recovers; canaries run after each publish;
//! poison commits are skipped without blocking newer ones; the repository quota holds; the audit
//! sampler finds nothing wrong in a clean index.

mod fakehost;

use cerag_catalog::Catalog;
use cerag_catalog::canary::{Canary, Mode};
use cerag_catalog::freshness::{Freshness, Policy};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::{Connector, RepoName};
use cerag_server::bus::MemoryBus;
use cerag_server::gateway::Gateway;
use cerag_server::ops::{CANARY, MemoryAlarms, POISON};
use cerag_server::pipeline::{MemoryNotifier, Pipeline, PipelineOptions, Priority, Work};
use fakehost::{FakeHost, HostRepo, git, push_payload, signed, write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const SECRET: &str = "webhook-secret";

struct Env {
    _dir: tempfile::TempDir,
    host: FakeHost,
    repo: HostRepo,
    catalog: Arc<Catalog>,
    alarms: Arc<MemoryAlarms>,
    pipeline: Arc<Pipeline<cerag_cas::MemoryStore>>,
    gateway: Arc<Gateway>,
    name: RepoName,
}

fn env(tweak: impl FnOnce(&mut PipelineOptions)) -> Env {
    env_with_files(
        &[
            (
                "app/checkout.py",
                "def checkout_total(cart):\n    return sum(cart)\n",
            ),
            ("app/util.py", "def helper():\n    return 1\n"),
        ],
        tweak,
    )
}

fn env_with_files(files: &[(&str, &str)], tweak: impl FnOnce(&mut PipelineOptions)) -> Env {
    let dir = tempfile::tempdir().unwrap();
    let host = FakeHost::start(dir.path());
    let repo = host.repo(dir.path(), "acme", "shop", files);
    let mut cfg = GitHubConfig::github_com(GitHubAuth::Token("t".into()));
    cfg.api = host.api.clone();
    cfg.webhook_secret = Some(SECRET.into());
    cfg.git_base = format!("file://{}", host.git_root.display());
    let gh: Arc<dyn Connector> = Arc::new(GitHub::new(cfg).unwrap());
    let bus = Arc::new(MemoryBus::new());
    let catalog = Arc::new(Catalog::in_memory().unwrap());
    let alarms = Arc::new(MemoryAlarms::default());
    let mut opts = PipelineOptions::new(dir.path().join("mirrors"));
    opts.coalesce = Duration::ZERO;
    tweak(&mut opts);
    let pipeline = Pipeline::new(
        bus.clone(),
        vec![gh.clone()],
        catalog.clone(),
        Arc::new(cerag_cas::MemoryStore::default()),
        Arc::new(MemoryNotifier::default()),
        opts,
    )
    .unwrap()
    .with_alarms(alarms.clone());
    let gateway = Gateway::new(vec![gh], bus);
    Env {
        _dir: dir,
        host,
        repo,
        catalog,
        alarms,
        pipeline: Arc::new(pipeline),
        gateway,
        name: RepoName::new("github.com", "acme", "shop"),
    }
}

impl Env {
    fn push(&self, id: &str, path: &str, body: &str) -> String {
        let before = self.repo.rev("main");
        write(&self.repo.work, path, body);
        let after = self.repo.commit_and_push("main", id);
        self.deliver(id, &before, &after);
        after
    }

    fn deliver(&self, id: &str, before: &str, after: &str) {
        let payload = push_payload("acme", "shop", "main", before, after);
        let bytes = serde_json::to_vec(&payload).unwrap();
        let (s, j) = self
            .gateway
            .receive("github.com", &signed(SECRET, "push", id, &bytes), &bytes);
        assert_eq!(s.as_u16(), 202, "{j}");
    }

    fn drain(&self) {
        self.pipeline.drain(Duration::from_millis(200)).unwrap();
    }

    fn head(&self) -> Option<String> {
        let s = self.catalog.resolve("github.com/acme/shop", "HEAD").unwrap()?;
        Some(self.catalog.generation(&s.generation).unwrap().unwrap().commit)
    }

    fn kinds(&self) -> Vec<(String, bool)> {
        self.alarms
            .all()
            .into_iter()
            .map(|a| (a.kind, a.recovered))
            .collect()
    }
}

#[test]
fn a_paused_repository_raises_freshness_alarms_within_the_thresholds_and_recovers() {
    use cerag_server::fleet::{
        cold::{ColdOptions, ColdTier},
        fanout::{Federation, FleetQuery, FleetScope},
        hotset::HotSet,
        node::{NodeTenant, QueryMode, QueryNode, ShardService},
        shard::ShardMap,
    };

    let e = env(|o| {
        o.freshness = Policy {
            lagging_secs: 1,
            stale_secs: 3,
            stale_commits: 20,
        }
    });
    let first = e.push("p1", "app/a.py", "def fixture_pause_marker():\n    return 1\n");
    e.drain();
    assert_eq!(e.head().as_deref(), Some(first.as_str()));
    assert!(
        e.pipeline
            .check_freshness(std::slice::from_ref(&e.name))
            .is_empty(),
        "fresh: no alarm"
    );

    e.pipeline.pause("github.com/acme/shop", "maintenance").unwrap();
    let second = e.push("p2", "app/b.py", "def fixture_pause_marker():\n    return 2\n");
    let behind_since = Instant::now();
    e.pipeline.route_once(16, Duration::ZERO).unwrap();
    // Fetch, then the index item it enqueues (deferred while paused).
    for _ in 0..2 {
        for p in Priority::ALL {
            e.pipeline.work_once(p, 16, Duration::ZERO).unwrap();
        }
    }
    assert_eq!(e.head().as_deref(), Some(first.as_str()), "paused: not indexed");
    assert!(e.pipeline.stats.paused.load(std::sync::atomic::Ordering::Relaxed) >= 1);
    // Check every 200 ms, as the watcher would, until the alarms fire.
    let mut lagging_at = None;
    let mut stale_at = None;
    while stale_at.is_none() {
        for t in e.pipeline.check_freshness(std::slice::from_ref(&e.name)) {
            match t.to {
                Freshness::Lagging => lagging_at = Some(behind_since.elapsed()),
                Freshness::Stale => stale_at = Some(behind_since.elapsed()),
                Freshness::Fresh => {}
            }
        }
        assert!(behind_since.elapsed() < Duration::from_secs(10), "no alarm");
        std::thread::sleep(Duration::from_millis(200));
    }
    let (lagging_at, stale_at) = (lagging_at.unwrap(), stale_at.unwrap());
    eprintln!(
        "alarms: lagging after {lagging_at:?} (threshold 1 s), stale after {stale_at:?} (threshold 3 s)"
    );
    // Within the threshold plus one check interval (and the clock's one-second resolution).
    assert!(
        lagging_at >= Duration::from_secs(1) && lagging_at < Duration::from_millis(2_500),
        "{lagging_at:?}"
    );
    assert!(
        stale_at >= Duration::from_secs(3) && stale_at < Duration::from_millis(4_500),
        "{stale_at:?}"
    );
    let marks = e.pipeline.watermarks(&e.name).unwrap();
    let head = marks.iter().find(|m| m.ref_name == "HEAD").unwrap();
    assert_eq!(head.lag_commits, Some(1));
    assert_eq!(head.observed.as_deref(), Some(second.as_str()));
    assert!(head.layers.iter().any(|l| l.layer == "lexical" && !l.caught_up));

    // Search the same published generation the paused pipeline serves.
    let node = Arc::new(QueryNode::new("fixture"));
    node.add_tenant(
        "acme",
        NodeTenant {
            catalog: e.catalog.clone(),
            cold: Arc::new(ColdTier::new(
                "acme",
                e.pipeline.store().clone(),
                None,
                ColdOptions::new(e._dir.path().join("cold")),
            )),
            resolver: None,
            hot: Arc::new(HotSet::default()),
        },
    );
    let federation = Federation::new(
        "acme",
        e.catalog.clone(),
        ShardMap::new(vec!["fixture".into()], 1),
        std::collections::HashMap::from([("fixture".into(), node as Arc<dyn ShardService>)]),
    );
    let result = federation
        .search(&FleetQuery {
            caller: None,
            scope: FleetScope::Repos(vec!["github.com/acme/shop".into()]),
            query: "fixture_pause_marker".into(),
            mode: QueryMode::Symbol,
            k: 8,
            deadline: None,
        })
        .unwrap();
    assert!(!result.partial);
    assert!(!result.hits.is_empty());
    assert!(
        result
            .hits
            .iter()
            .all(|hit| hit.commit == first && hit.path == "app/a.py"),
        "{result:?}"
    );

    // Resume: the deferred work runs, the ref catches up, and a recovery is reported.
    let resumed = Instant::now();
    assert!(e.pipeline.resume("github.com/acme/shop").unwrap());
    let deadline = Instant::now() + Duration::from_secs(60);
    while e.head().as_deref() != Some(second.as_str()) {
        assert!(Instant::now() < deadline, "not indexed after resume");
        // Deferred items come back after their delay; enqueue a reconciliation to catch up now.
        e.pipeline
            .enqueue(
                Priority::Backfill,
                &Work::Reconcile {
                    repo: e.name.clone(),
                    observed_ms: 1,
                },
            )
            .unwrap();
        e.drain();
    }
    let t = e.pipeline.check_freshness(std::slice::from_ref(&e.name));
    assert!(t.iter().any(|t| t.to == Freshness::Fresh && !t.is_alarm()));
    eprintln!(
        "published the new head and emitted recovery after {:?}",
        resumed.elapsed()
    );
    let kinds = e.kinds();
    assert!(
        kinds.contains(&("freshness".into(), false)) && kinds.contains(&("freshness".into(), true)),
        "{kinds:?}"
    );
}

#[test]
#[ignore = "BP-50 large repository drill; defaults to the small fixture"]
fn a_git_monorepo_catches_up_after_a_tenfold_commit_burst() {
    // The lower edge of class L (NFR-020). The small fixture exercises the same code path.
    let (count, timeout) = if std::env::var("CERAG_BP50_CLASS_L").as_deref() == Ok("1") {
        (100_001, Duration::from_secs(1_200))
    } else {
        (200, Duration::from_secs(120))
    };
    let files: Vec<_> = (0..count)
        .map(|i| format!("project{}/src/module{i}.py", i % 10))
        .collect();
    let bodies: Vec<_> = (0..256).map(|value| format!("value = {value}\n")).collect();
    let mut input: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(i, path)| (path.as_str(), bodies[i % bodies.len()].as_str()))
        .collect();
    let projects: Vec<_> = (0..10).map(|i| format!("project{i}/pyproject.toml")).collect();
    input.extend(
        projects
            .iter()
            .map(|path| (path.as_str(), "[project]\nname = 'fixture'\n")),
    );
    let e = env_with_files(&input, |opts| opts.coalesce = Duration::from_secs(2));
    let c0 = e.repo.rev("main");

    // Transfer the prepared objects once, then replay independent ref updates and deliveries on
    // schedule. This keeps Git commit creation and packing out of the delivery-rate measurement.
    let mut commits = vec![c0.clone()];
    for (i, path) in files.iter().take(10).enumerate() {
        write(&e.repo.work, path, &format!("value = {}\n", 1000 + i));
        git(&e.repo.work, &["add", path]);
        git(&e.repo.work, &["commit", "-qm", &format!("burst {i}")]);
        commits.push(git(&e.repo.work, &["rev-parse", "HEAD"]));
    }
    git(
        &e.repo.work,
        &["push", "-q", "origin", "HEAD:refs/heads/prepared"],
    );
    git(&e.repo.bare, &["update-ref", "-d", "refs/heads/prepared"]);

    let stop = Arc::new(AtomicBool::new(false));
    let workers = e.pipeline.run(stop.clone());
    let init = Instant::now();
    e.deliver("initial", &"0".repeat(40), &c0);
    while e.head().as_deref() != Some(&c0) {
        assert!(init.elapsed() < timeout, "initial index timed out");
        std::thread::sleep(Duration::from_millis(100));
    }
    let state = e
        .catalog
        .resolve("github.com/acme/shop", "HEAD")
        .unwrap()
        .unwrap();
    let initial = e.catalog.generation(&state.generation).unwrap().unwrap();
    assert_eq!(initial.stats.files, (count + projects.len()) as u64);
    eprintln!(
        "initial index from Git: {count} source files in {:?}",
        init.elapsed()
    );

    // A fixture baseline of one commit per 10 s. Deliver a commit each second for ten slots.
    let start = Instant::now();
    for (i, pair) in commits.windows(2).enumerate() {
        let due = start + Duration::from_secs(i as u64);
        if let Some(sleep) = due.checked_duration_since(Instant::now()) {
            std::thread::sleep(sleep);
        }
        git(
            &e.repo.bare,
            &["update-ref", "refs/heads/main", &pair[1], &pair[0]],
        );
        e.deliver(&format!("burst-{i}"), &pair[0], &pair[1]);
        assert!(due.elapsed() < Duration::from_secs(1), "missed delivery slot {i}");
    }
    eprintln!(
        "delivered 10 commits in {:?} at 1 s intervals (baseline 10 s)",
        start.elapsed()
    );
    let after_delivery = Instant::now();
    let final_commit = commits.last().unwrap();
    let mut measured = std::collections::BTreeMap::new();
    let marks = loop {
        let marks = e.pipeline.watermarks(&e.name).unwrap();
        let head = marks.iter().find(|m| m.ref_name == "HEAD").unwrap();
        for layer in &head.layers {
            if layer.commit.as_ref() == Some(final_commit) {
                measured
                    .entry(layer.layer.clone())
                    .or_insert_with(|| after_delivery.elapsed());
            }
        }
        if measured.contains_key("lexical") && measured.contains_key("graph") {
            assert_eq!(head.lag_commits, Some(0));
            break marks;
        }
        assert!(
            after_delivery.elapsed() < timeout,
            "burst did not catch up: {head:?}"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    stop.store(true, Ordering::Relaxed);
    for worker in workers {
        worker.join().unwrap();
    }
    let head = marks.iter().find(|m| m.ref_name == "HEAD").unwrap();
    for layer in &head.layers {
        match measured.get(&layer.layer) {
            Some(lag) => eprintln!(
                "{}: final commit published {lag:?} after last delivery",
                layer.layer
            ),
            None => eprintln!("{}: final commit unavailable in this fixture", layer.layer),
        }
    }
}

#[test]
fn canaries_run_after_each_publish_and_alarm_on_failure() {
    let e = env(|_| {});
    let c = Canary {
        name: "checkout".into(),
        query: "checkout total".into(),
        mode: Mode::Ranked,
        expect: vec!["app/checkout.py".into()],
        top_k: 5,
    };
    e.catalog
        .put_meta(
            "github.com/acme/shop",
            &format!("{CANARY}checkout"),
            &serde_json::to_string(&c).unwrap(),
        )
        .unwrap();
    e.push("c1", "app/x.py", "X = 1\n");
    e.drain();
    assert!(
        e.kinds().is_empty(),
        "passing canaries are quiet: {:?}",
        e.kinds()
    );
    // A change that breaks the canary's answer.
    std::fs::remove_file(e.repo.work.join("app/checkout.py")).unwrap();
    e.push("c2", "app/y.py", "Y = 1\n");
    e.drain();
    assert_eq!(e.kinds(), [("canary".to_string(), false)]);
    assert_eq!(
        e.pipeline
            .stats
            .canary_failures
            .load(std::sync::atomic::Ordering::Relaxed),
        1
    );
    let status = e
        .catalog
        .meta("github.com/acme/shop", "canary-status:checkout")
        .unwrap()
        .unwrap();
    assert!(status.contains("\"passed\":false"), "{status}");
    // Restored: a recovery.
    e.push(
        "c3",
        "app/checkout.py",
        "def checkout_total(cart):\n    return sum(cart)\n",
    );
    e.drain();
    assert_eq!(e.kinds().last(), Some(&("canary".to_string(), true)));
}

#[test]
fn a_poison_commit_is_skipped_and_never_blocks_newer_ones() {
    let e = env(|_| {});
    let bad = e.push("x1", "app/a.py", "A = 1\n");
    // Its work failed every attempt (the pipeline records this when it gives up).
    e.pipeline.record_poison(
        &Work::Index {
            repo: e.name.clone(),
            ref_name: "HEAD".into(),
            host_ref: "refs/heads/main".into(),
            commit: bad.clone(),
            observed_ms: 0,
        },
        "parser crashed",
    );
    e.drain();
    assert_ne!(e.head().as_deref(), Some(bad.as_str()), "skipped");
    assert!(
        e.catalog
            .meta("github.com/acme/shop", &format!("{POISON}{bad}"))
            .unwrap()
            .is_some()
    );
    assert!(e.kinds().contains(&("poison".to_string(), false)));
    let good = e.push("x2", "app/b.py", "B = 1\n");
    e.drain();
    assert_eq!(
        e.head().as_deref(),
        Some(good.as_str()),
        "the next commit is published"
    );
}

#[test]
fn the_repository_quota_holds_and_the_audit_sampler_is_clean() {
    let e = env(|o| o.max_repos = Some(1));
    e.push("q1", "app/a.py", "A = 1\n");
    e.drain();
    let other = e
        .host
        .repo(e._dir.path(), "acme", "other", &[("x.py", "X = 1\n")]);
    let before = other.rev("main");
    write(&other.work, "y.py", "Y = 1\n");
    let after = other.commit_and_push("main", "two");
    let payload = push_payload("acme", "other", "main", &before, &after);
    let bytes = serde_json::to_vec(&payload).unwrap();
    e.gateway
        .receive("github.com", &signed(SECRET, "push", "q2", &bytes), &bytes);
    e.drain();
    assert!(
        e.catalog
            .resolve("github.com/acme/other", "HEAD")
            .unwrap()
            .is_none(),
        "over quota"
    );
    assert!(e.kinds().contains(&("quota".to_string(), false)));
    let a = e.pipeline.audit_sample(&e.name, 10, 3).unwrap();
    assert!(a.files >= 2 && a.clean(), "{a:?}");
}
