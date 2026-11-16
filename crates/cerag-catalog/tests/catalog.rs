//! Catalogue behaviour: compare-and-swap, idempotent publish, rollback, crash safety, garbage collection.

use cerag_cas::{MemoryStore, SegmentKey, SegmentStore};
use cerag_catalog::generation::manifest_only_layers;
use cerag_catalog::manifest::{self, FileMode, FileRecord};
use cerag_catalog::{
    Catalog, CatalogError, GcPolicy, GenerationKind, GenerationRecord, NewGeneration, Stats, collect,
};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const REPO: &str = "test/repo";
const MAIN: &str = "refs/heads/main";

fn generation(store: &MemoryStore, commit: &str, files: &[(&str, &str)]) -> GenerationRecord {
    let recs = files.iter().map(|(p, oid)| {
        let seg = SegmentKey::of_content("test segment", oid.as_bytes());
        store.put(&seg, &oid.to_string()).unwrap();
        (
            p.to_string(),
            FileRecord {
                blob_oid: oid.to_string(),
                size: 1,
                mode: FileMode::Regular,
                class_flags: 0,
                reasons: vec![],
                language: None,
                segments: vec![("test".into(), seg)],
            },
        )
    });
    let root = manifest::build(store, recs).unwrap();
    GenerationRecord::new(NewGeneration {
        repo: REPO.into(),
        commit: commit.into(),
        parent: None,
        kind: GenerationKind::Base,
        root_manifest: root,
        layers: manifest_only_layers(),
        extractor_set: "x1".into(),
        config_hash: "c1".into(),
        model_versions: BTreeMap::new(),
        stats: Stats {
            files: files.len() as u64,
            ..Default::default()
        },
        created_at_unix: 1,
    })
}

#[test]
fn publish_is_idempotent_and_compare_and_swap_detects_races() {
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let g1 = generation(&store, "c1", &[("a", "1")]);
    let s1 = cat.publish(&g1, MAIN, None).unwrap();
    assert_eq!(s1.version, 1);
    // Same generation again: no new row, no move.
    assert_eq!(cat.publish(&g1, MAIN, Some(1)).unwrap(), s1);
    assert_eq!(cat.history(REPO, MAIN).unwrap().len(), 1);

    let g2 = generation(&store, "c2", &[("a", "2")]);
    // A writer that read before the first publish loses.
    match cat.publish(&g2, MAIN, None) {
        Err(CatalogError::Conflict {
            expected: None,
            actual: Some(1),
            ..
        }) => {}
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(
        cat.resolve(REPO, MAIN).unwrap().unwrap().generation,
        g1.id,
        "losing writer changed nothing"
    );
    assert!(
        cat.generation(&g2.id).unwrap().is_none(),
        "losing writer's generation was rolled back too"
    );
    let s2 = cat.publish(&g2, MAIN, Some(1)).unwrap();
    assert_eq!((s2.version, s2.generation.as_str()), (2, g2.id.as_str()));
}

#[test]
fn a_writer_that_loses_to_the_same_generation_adopts_it() {
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let g1 = generation(&store, "c1", &[("a", "1")]);
    // Both writers read "no ref"; the first publishes.
    let first = cat.publish(&g1, MAIN, None).unwrap();
    // The second built the same generation: its lost race is adopted, not an error.
    let lost = cat.publish(&g1, MAIN, None);
    assert!(matches!(lost, Err(CatalogError::Conflict { .. })));
    let (state, adopted) = cat.adopt_if_same(lost, REPO, MAIN, &g1.id).unwrap();
    assert!(adopted);
    assert_eq!(state, first);
    // A different generation still loses.
    let g2 = generation(&store, "c2", &[("a", "2")]);
    let lost = cat.publish(&g2, MAIN, None);
    assert!(matches!(
        cat.adopt_if_same(lost, REPO, MAIN, &g2.id),
        Err(CatalogError::Conflict { .. })
    ));
}

#[test]
fn generation_ids_ignore_time_and_parent_but_not_content() {
    let store = MemoryStore::new();
    let a = generation(&store, "c1", &[("a", "1")]);
    let mut n = NewGeneration {
        repo: a.repo.clone(),
        commit: a.commit.clone(),
        parent: Some("g-other".into()),
        kind: a.kind,
        root_manifest: a.root().unwrap(),
        layers: a.layers.clone(),
        extractor_set: a.extractor_set.clone(),
        config_hash: a.config_hash.clone(),
        model_versions: BTreeMap::new(),
        stats: a.stats.clone(),
        created_at_unix: 999,
    };
    assert_eq!(GenerationRecord::new(n.clone()).id, a.id);
    n.config_hash = "c2".into();
    assert_ne!(GenerationRecord::new(n).id, a.id);
    let mut tampered = a.clone();
    tampered.commit = "evil".into();
    assert!(!tampered.verify());
}

#[test]
fn rollback_is_a_pointer_move_under_ten_milliseconds() {
    let dir = tempfile::tempdir().unwrap();
    let store = MemoryStore::new();
    let cat = Catalog::open(&dir.path().join("catalog.sqlite")).unwrap();
    let g1 = generation(&store, "c1", &[("a", "1")]);
    let g2 = generation(&store, "c2", &[("a", "2")]);
    cat.publish(&g1, MAIN, None).unwrap();
    cat.publish(&g2, MAIN, Some(1)).unwrap();

    let mut times = Vec::new();
    for i in 0..21 {
        let t = Instant::now();
        let s = cat.rollback(REPO, MAIN, None).unwrap();
        times.push(t.elapsed());
        let want = if i % 2 == 0 { &g1.id } else { &g2.id };
        assert_eq!(&s.generation, want);
    }
    times.sort();
    let median = times[times.len() / 2];
    assert!(
        median < Duration::from_millis(10),
        "median rollback took {median:?}"
    );
    assert!(cat.rollback(REPO, MAIN, Some("g-missing")).is_err());
    assert_eq!(
        cat.history(REPO, MAIN).unwrap().last().unwrap().reason,
        "rollback"
    );
}

#[test]
fn a_failure_before_commit_leaves_no_partial_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.sqlite");
    let store = MemoryStore::new();
    let g1 = generation(&store, "c1", &[("a", "1")]);
    let g2 = generation(&store, "c2", &[("a", "2")]);
    {
        let cat = Catalog::open(&path).unwrap();
        cat.publish(&g1, MAIN, None).unwrap();
        let err = cat
            .publish_with(&g2, MAIN, Some(1), |_| {
                Err(CatalogError::Injected("crash".into()))
            })
            .unwrap_err();
        assert!(matches!(err, CatalogError::Injected(_)));
    }
    let cat = Catalog::open(&path).unwrap();
    assert_eq!(cat.resolve(REPO, MAIN).unwrap().unwrap().generation, g1.id);
    assert!(cat.generation(&g2.id).unwrap().is_none());
    assert_eq!(cat.history(REPO, MAIN).unwrap().len(), 1);
    assert_eq!(cat.all_generation_ids().unwrap(), vec![g1.id.clone()]);
}

#[test]
fn gc_keeps_retained_generations_and_sweeps_the_rest() {
    let store = MemoryStore::new();
    let cat = Catalog::in_memory().unwrap();
    let gens: Vec<GenerationRecord> = (0..6)
        .map(|i| {
            generation(
                &store,
                &format!("c{i}"),
                &[("shared", "s"), ("own", &format!("o{i}"))],
            )
        })
        .collect();
    let mut v = None;
    for g in &gens {
        v = Some(cat.publish(g, MAIN, v).unwrap().version);
    }
    cat.pin(&gens[0].id, "release").unwrap();
    let orphan = SegmentKey::of_content("test segment", b"orphan from a crashed ingest");
    store.put(&orphan, &"x").unwrap();

    // Grace period: nothing unreferenced is old enough yet.
    let r = collect(
        &cat,
        &store,
        GcPolicy {
            keep: 2,
            grace: Duration::from_secs(3600),
        },
    )
    .unwrap();
    assert_eq!(r.retained, 3, "current, previous, pinned");
    assert_eq!(r.forgotten.len(), 3);
    assert_eq!(r.swept, 0);
    assert!(r.young > 0);

    let r = collect(
        &cat,
        &store,
        GcPolicy {
            keep: 2,
            grace: Duration::ZERO,
        },
    )
    .unwrap();
    assert!(r.swept > 0);
    assert!(!store.contains(&orphan).unwrap());
    for g in [&gens[0], &gens[4], &gens[5]] {
        let files = manifest::files(&store, &g.root().unwrap()).unwrap();
        for (_, f) in files {
            assert!(
                store.contains(&f.segments[0].1).unwrap(),
                "segment of a retained generation was swept"
            );
        }
    }
    assert!(
        manifest::files(&store, &gens[2].root().unwrap()).is_err(),
        "unretained manifest was swept"
    );
    assert!(
        cat.rollback(REPO, MAIN, None).is_ok(),
        "rollback to the previous generation still works"
    );
}

/// NFR-034: a release reads the previous release's catalogue. A catalogue at schema version 2 (before
/// BP-25's repository settings) opens, keeps its generations and refs, and gains the new table.
#[test]
fn the_previous_schema_opens_and_upgrades() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("catalog.db");
    let store = MemoryStore::new();
    let g = generation(&store, "c1", &[("a.rs", "fn a() {}\n")]);
    {
        let c = Catalog::open(&path).unwrap();
        c.publish(&g, "HEAD", None).unwrap();
    }
    // Make it look like the previous release wrote it.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("DROP TABLE repo_meta; PRAGMA user_version = 2;")
            .unwrap();
    }
    let c = Catalog::open(&path).unwrap();
    let st = c.resolve(&g.repo, "HEAD").unwrap().unwrap();
    assert_eq!(st.generation, g.id);
    let back = c.generation(&g.id).unwrap().unwrap();
    assert_eq!(back, g, "records round-trip, checksum included");
    c.put_meta(&g.repo, "paused", "x").unwrap();
    assert_eq!(c.meta(&g.repo, "paused").unwrap().as_deref(), Some("x"));
    // A record serialised without BP-25's fields still reads (and an unquarantined one is unchanged).
    let json = serde_json::to_string(&g).unwrap();
    assert!(!json.contains("quarantined"));
    let parsed: cerag_catalog::GenerationRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.stats.quarantined, 0);
}
