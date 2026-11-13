//! Ingesting real repositories: repeatability, force pushes, special files and crash safety.

use cerag_cas::SegmentStore;
use cerag_catalog::manifest::{self, FileMode, LFS_POINTER};
use cerag_catalog::{CatalogError, Change, Index, IngestOptions, ingest};
use cerag_git::Repo;
use std::path::Path;
use std::process::Command;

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

fn opts(rev: &str) -> IngestOptions {
    IngestOptions {
        repo_name: "local/test".into(),
        rev: rev.into(),
        ref_name: "refs/heads/main".into(),
        config_hash: "cfg".into(),
        isolation: Default::default(),
    }
}

fn sample_repo(dir: &Path) {
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::create_dir_all(dir.join("src/nested")).unwrap();
    std::fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    std::fs::write(dir.join("src/nested/mod.rs"), "pub fn b() {}\n").unwrap();
    std::fs::write(dir.join("README.md"), "# hi\n").unwrap();
    std::fs::write(
        dir.join("model.bin"),
        "version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n",
    )
    .unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "one"]);
}

fn manifest_bytes(index: &Index, generation: &str) -> Vec<u8> {
    let root = index
        .catalog
        .generation(generation)
        .unwrap()
        .unwrap()
        .root()
        .unwrap();
    let mut keys = Vec::new();
    manifest::node_keys(&index.store, &root, &mut keys).unwrap();
    keys.iter()
        .flat_map(|k| index.store.get_raw(k).unwrap().unwrap())
        .collect()
}

#[test]
fn ingesting_the_same_commit_twice_is_byte_identical_and_does_not_move_the_ref() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    sample_repo(&src);
    let repo = Repo::open(&src).unwrap();

    let a = Index::open(tmp.path().join("a")).unwrap();
    let r1 = ingest(&repo, &a.store, &a.catalog, &opts("main")).unwrap();
    assert!(r1.moved);
    let r2 = ingest(&repo, &a.store, &a.catalog, &opts("main")).unwrap();
    assert!(!r2.moved);
    assert_eq!(r1.generation.id, r2.generation.id);
    assert_eq!(r2.ref_state.version, 1);

    // A separate index from scratch produces the same generation ID and the same manifest bytes.
    let b = Index::open(tmp.path().join("b")).unwrap();
    let r3 = ingest(&repo, &b.store, &b.catalog, &opts("main")).unwrap();
    assert_eq!(r3.generation.id, r1.generation.id);
    assert_eq!(
        manifest_bytes(&a, &r1.generation.id),
        manifest_bytes(&b, &r3.generation.id)
    );

    let files = a.files(&r1.generation.id).unwrap();
    let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(
        paths,
        ["README.md", "model.bin", "src/lib.rs", "src/nested/mod.rs"]
    );
    let lfs = &files[1].1;
    assert_eq!(lfs.class_flags & LFS_POINTER, LFS_POINTER, "LFS pointer flagged");
    assert_eq!(r1.generation.stats.lfs_pointers, 1);
    assert_eq!(files[2].1.mode, FileMode::Regular);
}

#[test]
fn a_force_push_publishes_a_new_generation_and_keeps_the_old_one_readable() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    sample_repo(&src);
    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let first = ingest(&repo, &idx.store, &idx.catalog, &opts("main"))
        .unwrap()
        .generation;

    // Rewrite history: an unrelated root commit replaces main.
    git(&src, &["checkout", "-q", "--orphan", "rewrite"]);
    git(&src, &["rm", "-q", "-r", "--cached", "."]);
    std::fs::write(src.join("src/lib.rs"), "pub fn rewritten() {}\n").unwrap();
    git(&src, &["add", "src/lib.rs"]);
    git(&src, &["commit", "-q", "-m", "rewritten"]);
    git(&src, &["branch", "-f", "main", "rewrite"]);

    let second = ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    assert!(second.moved);
    assert_eq!(second.generation.parent.as_deref(), Some(first.id.as_str()));
    assert_eq!(
        idx.catalog
            .observations("local/test", "refs/heads/main")
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        idx.files(&first.id).unwrap().len(),
        4,
        "old generation still readable"
    );
    let diff = idx.diff(&first.id, &second.generation.id).unwrap();
    assert!(diff.contains(&Change::Modified("src/lib.rs".into())));
    assert!(diff.contains(&Change::Removed("README.md".into())));

    let back = idx
        .catalog
        .rollback("local/test", "refs/heads/main", None)
        .unwrap();
    assert_eq!(back.generation, first.id);
}

#[test]
fn a_crash_during_publish_leaves_the_previous_generation_serving() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    sample_repo(&src);
    let repo = Repo::open(&src).unwrap();
    let root = tmp.path().join("idx");
    let first = {
        let idx = Index::open(&root).unwrap();
        ingest(&repo, &idx.store, &idx.catalog, &opts("main"))
            .unwrap()
            .generation
    };
    std::fs::write(src.join("README.md"), "# changed\n").unwrap();
    git(&src, &["commit", "-q", "-am", "two"]);
    {
        let idx = Index::open(&root).unwrap();
        let err = cerag_catalog::ingest::ingest_with(&repo, &idx.store, &idx.catalog, &opts("main"), |_| {
            Err(CatalogError::Injected("killed".into()))
        })
        .unwrap_err();
        assert!(err.to_string().contains("killed"));
    }
    let idx = Index::open(&root).unwrap();
    let state = idx
        .catalog
        .resolve("local/test", "refs/heads/main")
        .unwrap()
        .unwrap();
    assert_eq!(state.generation, first.id);
    assert_eq!(idx.catalog.all_generation_ids().unwrap(), vec![first.id.clone()]);
    // The crashed ingest's manifest nodes are orphans: present, unreferenced, swept by GC after the grace period.
    let report = cerag_catalog::collect(
        &idx.catalog,
        &idx.store,
        cerag_catalog::GcPolicy {
            keep: 5,
            grace: std::time::Duration::ZERO,
        },
    )
    .unwrap();
    assert!(report.swept > 0);
    assert_eq!(idx.files(&first.id).unwrap().len(), 4);
}

#[test]
fn unsafe_paths_are_skipped_and_counted() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path();
    git(src, &["init", "-q", "-b", "main"]);
    let blob = {
        let mut child = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(src)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        child.stdin.take().unwrap().write_all(b"x\n").unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_string()
    };
    let mut mk = Command::new("git")
        .args(["mktree", "--missing"])
        .current_dir(src)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write;
        let mut stdin = mk.stdin.take().unwrap();
        writeln!(stdin, "100644 blob {blob}\t..").unwrap();
        writeln!(stdin, "100644 blob {blob}\tok.txt").unwrap();
    }
    let tree = String::from_utf8(mk.wait_with_output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_string();
    let commit = git(src, &["commit-tree", &tree, "-m", "crafted"]);
    let repo = Repo::open(src).unwrap();
    let idx = Index::open(src.join(".cerag-idx")).unwrap();
    let r = ingest(&repo, &idx.store, &idx.catalog, &opts(&commit)).unwrap();
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.generation.stats.skipped_paths, 1);
    let files = idx.files(&r.generation.id).unwrap();
    assert_eq!(
        files.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(),
        ["ok.txt"]
    );
}

#[test]
fn concurrent_ingests_of_the_same_commit_all_succeed() {
    // The daemon's indexer and `cerag index` can index HEAD at the same moment (BP-12). Whoever loses
    // the ref's compare-and-swap finds the same generation published and adopts it.
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    sample_repo(&src);
    let dir = tmp.path().join("idx");
    Index::open(&dir).unwrap();
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(6));
    let results: Vec<_> = (0..6)
        .map(|_| {
            let (src, dir, barrier) = (src.clone(), dir.clone(), barrier.clone());
            std::thread::spawn(move || {
                let repo = Repo::open(&src).unwrap();
                let idx = Index::open(&dir).unwrap();
                barrier.wait();
                ingest(&repo, &idx.store, &idx.catalog, &opts("main")).map(|r| (r.generation.id, r.moved))
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|h| h.join().unwrap())
        .collect();
    let ok: Vec<_> = results
        .iter()
        .map(|r| r.as_ref().unwrap_or_else(|e| panic!("{e}")))
        .collect();
    assert!(ok.iter().all(|(id, _)| *id == ok[0].0), "one generation");
    assert_eq!(
        ok.iter().filter(|(_, moved)| *moved).count(),
        1,
        "one writer moved the ref"
    );
}
