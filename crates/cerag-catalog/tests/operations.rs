//! Operating the index (BP-25): canaries, shadow reads, the audit sampler, quarantined files,
//! rollback by version and side-by-side migrations.

use cerag_cas::{MemoryStore, SegmentStore};
use cerag_catalog::canary::{self, Canary, Mode};
use cerag_catalog::ingest::{FACTS_SEGMENT, QUARANTINE_AFTER, QUARANTINE_SEGMENT, failure_key};
use cerag_catalog::migrate::{self, Migration, Selector};
use cerag_catalog::{Catalog, IngestOptions, ingest_into, manifest, sample};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo(dir: &Path, name: &str) -> cerag_git::Repo {
    let d = dir.join(name);
    std::fs::create_dir_all(d.join("src")).unwrap();
    git(&d, &["init", "-q", "-b", "main"]);
    std::fs::write(
        d.join("src/login.py"),
        "def authenticate_user(name, password):\n    return check_password(name, password)\n",
    )
    .unwrap();
    std::fs::write(
        d.join("src/billing.py"),
        "class InvoiceRenderer:\n    def render(self, invoice):\n        return str(invoice)\n",
    )
    .unwrap();
    std::fs::write(d.join("README.md"), "# Service\n\nLogin and billing.\n").unwrap();
    git(&d, &["add", "-A"]);
    git(&d, &["commit", "-q", "-m", "one"]);
    cerag_git::Repo::open(&d).unwrap()
}

fn opts(repo: &str, cfg: &str) -> IngestOptions {
    IngestOptions {
        repo_name: repo.into(),
        rev: "HEAD".into(),
        ref_name: "HEAD".into(),
        config_hash: cfg.into(),
        isolation: Default::default(),
    }
}

#[test]
fn canaries_pass_fail_and_shadow_reads_compare() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(dir.path(), "a");
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let g = ingest_into(&r, &store, &cat, &opts("a", "v1"))
        .unwrap()
        .generation;
    let good = Canary {
        name: "login".into(),
        query: "authenticate user".into(),
        mode: Mode::Ranked,
        expect: vec!["src/login.py".into()],
        top_k: 5,
    };
    assert!(canary::run(&store, &g, &good).unwrap().passed);
    let sym = Canary {
        name: "renderer".into(),
        query: "InvoiceRenderer".into(),
        mode: Mode::Symbol,
        expect: vec!["src/billing.py".into()],
        top_k: 3,
    };
    assert!(canary::run(&store, &g, &sym).unwrap().passed);
    let bad = Canary {
        expect: vec!["src/missing.py".into()],
        ..good.clone()
    };
    let o = canary::run(&store, &g, &bad).unwrap();
    assert!(!o.passed);
    assert_eq!(o.missing, ["src/missing.py"]);
    // Shadow reads: the same commit with another configuration answers the same.
    let g2 = ingest_into(
        &r,
        &store,
        &cat,
        &IngestOptions {
            ref_name: "HEAD@candidate/m".into(),
            ..opts("a", "v2")
        },
    )
    .unwrap()
    .generation;
    assert_ne!(g.id, g2.id);
    let qs = vec![
        ("authenticate".to_string(), Mode::Ranked),
        ("InvoiceRenderer".to_string(), Mode::Symbol),
    ];
    let s = canary::shadow(&store, &g, &g2, &qs, 5, 0.9).unwrap();
    assert_eq!(s.queries, 2);
    assert!(
        (s.mean_overlap - 1.0).abs() < 1e-9 && s.divergent.is_empty(),
        "{s:?}"
    );
}

#[test]
fn the_audit_sampler_finds_corruption() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(dir.path(), "a");
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let g = ingest_into(&r, &store, &cat, &opts("a", "v1"))
        .unwrap()
        .generation;
    let iso = Default::default();
    let a = sample::audit(&r, &store, &g, 10, 1, &iso).unwrap();
    assert_eq!(a.files, 3);
    assert!(a.segments >= 5 && a.clean(), "{a:?}");
    // Corrupt one stored facts segment: same key, other content.
    let root = cerag_cas::SegmentKey::from_hex(&g.root_manifest).unwrap();
    let files = manifest::files(&store, &root).unwrap();
    let (path, rec) = files.iter().find(|(p, _)| p == "src/login.py").unwrap();
    let (_, key) = rec.segments.iter().find(|(n, _)| n == FACTS_SEGMENT).unwrap();
    let other = files
        .iter()
        .find(|(p, _)| p == "src/billing.py")
        .unwrap()
        .1
        .segments
        .iter()
        .find(|(n, _)| n == FACTS_SEGMENT)
        .unwrap()
        .1;
    let known_good = store.get_raw(key).unwrap().unwrap();
    let corrupted_at = std::time::Instant::now();
    store.tamper(key, store.get_raw(&other).unwrap().unwrap());
    let a = sample::audit(&r, &store, &g, 10, 1, &iso).unwrap();
    assert_eq!(a.mismatches.len(), 1, "{a:?}");
    assert_eq!(
        (
            &a.mismatches[0].path,
            a.mismatches[0].segment.as_str(),
            a.mismatches[0].problem.as_str()
        ),
        (path, "facts", "differs")
    );
    eprintln!("corrupted facts detected after {:?}", corrupted_at.elapsed());

    // Rehearse restoring the affected object from a known-good copy and checking the same sample.
    let repair_started = std::time::Instant::now();
    store.tamper(key, known_good);
    assert!(sample::audit(&r, &store, &g, 10, 1, &iso).unwrap().clean());
    eprintln!(
        "restored facts passed the audit after {:?}",
        repair_started.elapsed()
    );
}

#[test]
fn a_file_that_keeps_failing_is_quarantined_without_blocking_publication() {
    let dir = tempfile::tempdir().unwrap();
    let r = repo(dir.path(), "a");
    // Find the facts key the parser would write for src/login.py.
    let probe = MemoryStore::new();
    let g = ingest_into(&r, &probe, &Catalog::in_memory().unwrap(), &opts("a", "v1"))
        .unwrap()
        .generation;
    let root = cerag_cas::SegmentKey::from_hex(&g.root_manifest).unwrap();
    let files = manifest::files(&probe, &root).unwrap();
    let key = files
        .iter()
        .find(|(p, _)| p == "src/login.py")
        .unwrap()
        .1
        .segments
        .iter()
        .find(|(n, _)| n == FACTS_SEGMENT)
        .unwrap()
        .1;
    // A store where that blob has already failed QUARANTINE_AFTER times.
    let store = MemoryStore::new();
    for n in 1..=QUARANTINE_AFTER {
        store
            .put(
                &failure_key(&key, n),
                &cerag_catalog::ingest::ParseFailure {
                    path: "src/login.py".into(),
                    attempt: n,
                    error: "timeout".into(),
                },
            )
            .unwrap();
    }
    let cat = Catalog::in_memory().unwrap();
    let rep = ingest_into(&r, &store, &cat, &opts("a", "v1")).unwrap();
    assert_eq!(
        rep.generation.stats.quarantined, 1,
        "published, with the file counted"
    );
    let root = cerag_cas::SegmentKey::from_hex(&rep.generation.root_manifest).unwrap();
    let files = manifest::files(&store, &root).unwrap();
    let login = &files.iter().find(|(p, _)| p == "src/login.py").unwrap().1;
    assert!(
        login.segments.iter().any(|(n, _)| n == QUARANTINE_SEGMENT),
        "visible marker"
    );
    assert!(!login.segments.iter().any(|(n, _)| n == FACTS_SEGMENT));
    assert!(!store.contains(&key).unwrap(), "not parsed again");
    // The other files are untouched.
    let billing = &files.iter().find(|(p, _)| p == "src/billing.py").unwrap().1;
    assert!(billing.segments.iter().any(|(n, _)| n == FACTS_SEGMENT));
    // One earlier failure is not enough.
    let once = MemoryStore::new();
    once.put(
        &failure_key(&key, 1),
        &cerag_catalog::ingest::ParseFailure {
            path: "x".into(),
            attempt: 1,
            error: "e".into(),
        },
    )
    .unwrap();
    let rep = ingest_into(&r, &once, &Catalog::in_memory().unwrap(), &opts("a", "v1")).unwrap();
    assert_eq!(rep.generation.stats.quarantined, 0);
}

#[test]
fn a_migration_builds_beside_switches_and_rolls_back() {
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let mut repos = Vec::new();
    for name in ["a", "b", "c"] {
        let r = repo(dir.path(), name);
        ingest_into(&r, &store, &cat, &opts(name, "v1")).unwrap();
        repos.push((name.to_string(), dir.path().join(name)));
    }
    let m = Migration {
        id: "m1".into(),
        repos: vec![],
        config_hash: "v2".into(),
        files_per_sec: 100.0,
    };
    let est = migrate::estimate(&cat, &m).unwrap();
    assert_eq!((est.refs, est.files), (3, 9));
    assert!((est.seconds - 0.09).abs() < 1e-9);
    let opener = |name: &str| {
        repos
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, p)| cerag_git::Repo::open(p).unwrap())
    };
    let iso = Default::default();
    // Throttled: two refs per step.
    let b1 = migrate::build(&store, &cat, &m, &opener, &iso, 2, Duration::ZERO).unwrap();
    assert_eq!((b1.built.len(), b1.remaining), (2, 1));
    let b2 = migrate::build(&store, &cat, &m, &opener, &iso, 2, Duration::ZERO).unwrap();
    assert_eq!((b2.built.len(), b2.done, b2.remaining), (1, 2, 0));
    // Old generations keep serving while candidates exist.
    let old: Vec<String> = ["a", "b", "c"]
        .iter()
        .map(|r| cat.resolve(r, "HEAD").unwrap().unwrap().generation)
        .collect();
    let pairs = migrate::pairs(&cat, &m).unwrap();
    assert_eq!(pairs.len(), 3);
    let new_cfg = pairs[0].3.config_hash.clone();
    for (_, _, cur, cand) in &pairs {
        assert_ne!(
            cur.config_hash, cand.config_hash,
            "built with the new configuration"
        );
        assert_eq!(cand.config_hash, new_cfg);
        assert_eq!(cur.commit, cand.commit);
        let s = canary::shadow(&store, cur, cand, &[("billing".into(), Mode::Ranked)], 5, 0.9).unwrap();
        assert!(s.divergent.is_empty());
    }
    let sw = migrate::switch(&cat, &m).unwrap();
    assert_eq!(sw.moves.len(), 3);
    for (i, r) in ["a", "b", "c"].iter().enumerate() {
        let now = cat
            .generation(&cat.resolve(r, "HEAD").unwrap().unwrap().generation)
            .unwrap()
            .unwrap();
        assert_eq!(now.config_hash, new_cfg);
        assert_ne!(now.id, old[i]);
        assert!(
            cat.resolve(r, &migrate::candidate_ref("HEAD", "m1"))
                .unwrap()
                .is_none()
        );
    }
    // Rollback by configuration: plan first, then apply.
    let plan = migrate::rollback(&cat, &[], &Selector::Config(new_cfg.clone()), true).unwrap();
    assert_eq!(plan.moves.len(), 3);
    assert_eq!(
        cat.generation(&cat.resolve("a", "HEAD").unwrap().unwrap().generation)
            .unwrap()
            .unwrap()
            .config_hash,
        new_cfg,
        "a dry run moves nothing"
    );
    let done = migrate::rollback(
        &cat,
        &["b".to_string()],
        &Selector::Config(new_cfg.clone()),
        false,
    )
    .unwrap();
    assert_eq!(done.moves.len(), 1);
    assert_eq!(cat.resolve("b", "HEAD").unwrap().unwrap().generation, old[1]);
    let all = migrate::rollback(&cat, &[], &Selector::Config(new_cfg.clone()), false).unwrap();
    assert_eq!(all.moves.len(), 2);
    for (i, r) in ["a", "b", "c"].iter().enumerate() {
        assert_eq!(cat.resolve(r, "HEAD").unwrap().unwrap().generation, old[i]);
    }
    // Nothing earlier to return to: reported, not moved.
    let d = repo(dir.path(), "d");
    let only = ingest_into(&d, &store, &cat, &opts("d", "v1"))
        .unwrap()
        .generation;
    let stuck = migrate::rollback(
        &cat,
        &["d".to_string()],
        &Selector::Config(only.config_hash),
        false,
    )
    .unwrap();
    assert_eq!((stuck.moves.len(), stuck.stuck.len()), (0, 1));
    assert_eq!(cat.resolve("d", "HEAD").unwrap().unwrap().generation, only.id);
    // An aborted migration leaves no candidates.
    let m2 = Migration {
        id: "m2".into(),
        ..m.clone()
    };
    migrate::build(&store, &cat, &m2, &opener, &iso, 10, Duration::ZERO).unwrap();
    assert_eq!(migrate::abort(&cat, &m2).unwrap(), 3);
    assert!(migrate::pairs(&cat, &m2).unwrap().is_empty());
}
