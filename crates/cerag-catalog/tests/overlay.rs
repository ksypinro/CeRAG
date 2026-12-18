//! Working-tree overlays (ING-060 to ING-064, INC-091).

use cerag_catalog::{Index, IngestOptions, OverlayOptions, ingest, update_overlay};
use cerag_git::Repo;
use cerag_lexical::{Filters, Limits, Mode};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) {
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
}

fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn opts(rev: &str) -> IngestOptions {
    IngestOptions {
        repo_name: "t".into(),
        rev: rev.into(),
        ref_name: "refs/heads/main".into(),
        config_hash: "c".into(),
        isolation: Default::default(),
    }
}

fn overlay_opts() -> OverlayOptions {
    OverlayOptions {
        repo_name: "t".into(),
        workspace: "default".into(),
        isolation: Default::default(),
    }
}

/// Paths of literal-search hits in a generation.
fn find(idx: &Index, repo: &Repo, generation: &str, q: &str) -> Vec<String> {
    let (shards, hidden) = idx.search_view(generation).unwrap();
    let f = Filters {
        hidden,
        ..Default::default()
    };
    let src = cerag_catalog::RepoText {
        repo,
        store: &idx.store,
    };
    let r = cerag_lexical::grep(
        &shards,
        &src,
        q,
        &Mode::Literal {
            case_insensitive: false,
            whole_word: false,
        },
        &f,
        &Limits::default(),
    )
    .unwrap();
    let mut v: Vec<String> = r.hits.into_iter().map(|h| h.path).collect();
    v.sort();
    v.dedup();
    v
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf, Repo, Index) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "app/server.py", "def serve():\n    return old_handler()\n");
    write(&src, "app/legacy.py", "def legacy_entry():\n    pass\n");
    write(&src, "README.md", "# demo\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "base"]);
    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    (tmp, src, repo, idx)
}

#[test]
fn overlay_makes_unsaved_work_searchable_and_hides_the_old() {
    let (_t, src, repo, idx) = setup();
    write(
        &src,
        "app/server.py",
        "def serve():\n    return new_handler()\n\ndef freshly_written():\n    pass\n",
    );
    std::fs::remove_file(src.join("app/legacy.py")).unwrap();
    write(&src, "app/untracked.py", "def brand_new_untracked():\n    pass\n");
    write(
        &src,
        "secrets.py",
        &format!("TOKEN = \"ghp_{}\"\n", "Ab1Cd2Ef3Gh4Ij5Kl6Mn7Op8Qr9St0Uv1Wx2Y"),
    );

    let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
    assert!(r.exact_base);
    assert_eq!((r.changed, r.deleted), (3, 1), "{r:?}");
    let g = &r.generation.id;
    assert_eq!(find(&idx, &repo, g, "freshly_written"), ["app/server.py"]);
    assert_eq!(find(&idx, &repo, g, "brand_new_untracked"), ["app/untracked.py"]);
    assert!(
        find(&idx, &repo, g, "old_handler").is_empty(),
        "the base version of a changed file is hidden"
    );
    assert!(
        find(&idx, &repo, g, "legacy_entry").is_empty(),
        "deleted files are hidden"
    );
    assert_eq!(
        find(&idx, &repo, g, "# demo"),
        ["README.md"],
        "unchanged files still come from the base"
    );
    assert!(
        find(&idx, &repo, g, "Ab1Cd2Ef3Gh4").is_empty(),
        "secrets in uncommitted files are masked"
    );
    // The base generation is unchanged.
    let base = &r.base.id;
    assert_eq!(find(&idx, &repo, base, "old_handler"), ["app/server.py"]);
    // The overlay manifest is the working tree.
    let files: Vec<String> = idx.files(g).unwrap().into_iter().map(|(p, _)| p).collect();
    assert_eq!(
        files,
        ["README.md", "app/server.py", "app/untracked.py", "secrets.py"]
    );
    // Symbols too.
    let (shards, hidden) = idx.search_view(g).unwrap();
    let s = cerag_lexical::symbols(
        &shards,
        "freshly_written",
        &Filters {
            hidden,
            ..Default::default()
        },
        &Limits::default(),
    );
    assert_eq!(s.hits[0].path, "app/server.py");
}

#[test]
fn committing_unchanged_work_reuses_its_segments() {
    let (_t, src, repo, idx) = setup();
    write(&src, "app/server.py", "def serve():\n    return new_handler()\n");
    write(&src, "app/extra.py", "def extra():\n    pass\n");
    let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
    assert_eq!(r.scanned, 2);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "work"]);
    let committed = ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    assert_eq!(
        committed.scanned, 0,
        "segments from the overlay are reused when the work is committed (ING-062)"
    );
}

#[test]
fn head_moves_rebase_the_overlay() {
    let (_t, src, repo, idx) = setup();
    write(
        &src,
        "app/server.py",
        "def serve():\n    return committed_change()\n",
    );
    git(&src, &["commit", "-q", "-am", "ahead of the index"]);
    write(&src, "app/wip.py", "def work_in_progress():\n    pass\n");
    // HEAD has no generation yet: the nearest ancestor plus a computed diff serves.
    let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
    assert!(!r.exact_base);
    assert_eq!(r.changed, 2, "the committed change and the new file");
    let g = r.generation.id.clone();
    assert_eq!(find(&idx, &repo, &g, "committed_change"), ["app/server.py"]);
    assert_eq!(find(&idx, &repo, &g, "work_in_progress"), ["app/wip.py"]);
    assert!(find(&idx, &repo, &g, "old_handler").is_empty());
    // Once HEAD is indexed, the overlay rebases onto it and carries only the working change.
    ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
    assert!(r.exact_base);
    assert_eq!((r.changed, r.deleted), (1, 0));
    assert_eq!(
        find(&idx, &repo, &r.generation.id, "work_in_progress"),
        ["app/wip.py"]
    );
}

#[test]
fn control_file_changes_reclassify_everything() {
    let (_t, src, repo, idx) = setup();
    write(&src, ".ceragignore", "app/\n");
    let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
    assert!(
        find(&idx, &repo, &r.generation.id, "old_handler").is_empty(),
        "newly ignored files drop out"
    );
}

#[test]
fn a_single_save_updates_quickly() {
    let (_t, src, repo, idx) = setup();
    for i in 0..1500 {
        write(
            &src,
            &format!("pkg{}/m{i}.py", i % 30),
            &format!("def f{i}(x):\n    return x + {i}\n"),
        );
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "many"]);
    ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    let mut times = Vec::new();
    for i in 0..5 {
        write(&src, "pkg3/m3.py", &format!("def saved_now_{i}():\n    pass\n"));
        let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
        assert_eq!(
            find(&idx, &repo, &r.generation.id, &format!("saved_now_{i}")),
            ["pkg3/m3.py"]
        );
        times.push(r.elapsed);
    }
    times.sort();
    println!("overlay update on 1,503 files: {times:?}");
    assert!(
        times[2] < Duration::from_secs(2),
        "median overlay update {:?}",
        times[2]
    );
}

/// Save-to-overlay latency on a larger repository. Ignored by default; run in release mode:
/// `CERAG_BENCH_FILES=20000 cargo test --release -p cerag-catalog --test overlay -- --ignored --nocapture`.
#[test]
#[ignore]
fn overlay_latency_large() {
    let n: usize = std::env::var("CERAG_BENCH_FILES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    for i in 0..n {
        write(
            &src,
            &format!("pkg{}/sub{}/m{i}.py", i % 50, i % 7),
            &format!(
                "def f{i}(x):\n    \"\"\"Doc {i}.\"\"\"\n    return helper_{}(x) + {i}\n",
                i % 100
            ),
        );
    }
    let t = std::time::Instant::now();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "many"]);
    let commit_s = t.elapsed();
    let repo = Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let t = std::time::Instant::now();
    ingest(&repo, &idx.store, &idx.catalog, &opts("main")).unwrap();
    let index_s = t.elapsed();
    let mut times = Vec::new();
    for i in 0..20 {
        write(
            &src,
            &format!("pkg{}/sub0/m{}.py", i % 50, i),
            &format!("def edited_{i}():\n    pass\n"),
        );
        let r = update_overlay(&repo, &idx.store, &idx.catalog, &overlay_opts()).unwrap();
        times.push(r.elapsed);
    }
    times.sort();
    println!("{n} files: commit {commit_s:?}, base index {index_s:?}");
    println!(
        "overlay update after one save: p50 {:?}, p95 {:?}, max {:?}",
        times[10], times[18], times[19]
    );
}

/// The commit a branch or `HEAD` points at.
fn rev(src: &Path, r: &str) -> String {
    let out = Command::new("git")
        .args(["rev-parse", r])
        .current_dir(src)
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn queue_opts() -> cerag_catalog::queue::QueueOptions {
    cerag_catalog::queue::QueueOptions {
        repo_name: "t".into(),
        base: "main".into(),
        namespace: "refs/heads".into(),
        isolation: Default::default(),
    }
}

fn generation_of(idx: &Index, r: &str) -> Option<String> {
    use cerag_catalog::CatalogStore;
    CatalogStore::resolve(&idx.catalog, "t", r)
        .unwrap()
        .map(|s| s.generation)
}

#[test]
fn merge_queue_entries_get_overlays_in_queue_order_and_leave_with_their_entries() {
    let (_t, src, repo, idx) = setup();
    let main = rev(&src, "main");
    // Queue: pr-11 (adds queue_first) then pr-7 (on top, replaces old_handler).
    git(
        &src,
        &["checkout", "-q", "-b", "gh-readonly-queue/main/pr-11-aaaa111"],
    );
    write(&src, "app/first.py", "def queue_first():\n    pass\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "merge group 11"]);
    let one = rev(&src, "HEAD");
    git(
        &src,
        &["checkout", "-q", "-b", "gh-readonly-queue/main/pr-7-bbbb222"],
    );
    write(
        &src,
        "app/server.py",
        "def serve():\n    return queued_handler()\n",
    );
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "merge group 7"]);
    let two = rev(&src, "HEAD");
    // An entry for another base and a branch that is not a queue entry are ignored.
    git(&src, &["branch", "gh-readonly-queue/release/pr-3-cccc333", &main]);
    git(&src, &["branch", "feature/pr-4-dddd", &main]);
    git(&src, &["checkout", "-q", "main"]);

    let r = cerag_catalog::queue::update_queue(&repo, &idx.store, &idx.catalog, &queue_opts()).unwrap();
    assert_eq!(r.base_commit, main);
    let order: Vec<(u64, &str)> = r
        .entries
        .iter()
        .map(|p| (p.entry.number, p.entry.commit.as_str()))
        .collect();
    assert_eq!(
        order,
        [(11, one.as_str()), (7, two.as_str())],
        "queue order is commit order"
    );
    assert_eq!(r.entries[0].ref_name, "queue/main/pr-11");
    assert_eq!((r.entries[1].changed, r.entries[1].deleted), (2, 0), "{r:?}");
    assert!(r.removed.is_empty() && r.warnings.is_empty(), "{r:?}");

    let g11 = generation_of(&idx, "queue/main/pr-11").unwrap();
    let g7 = generation_of(&idx, "queue/main/pr-7").unwrap();
    assert_eq!(
        generation_of(&idx, "queue/main").as_deref(),
        Some(g7.as_str()),
        "the tail"
    );
    assert_eq!(find(&idx, &repo, &g11, "queue_first"), ["app/first.py"]);
    assert!(
        find(&idx, &repo, &g11, "queued_handler").is_empty(),
        "pr-7 is behind pr-11"
    );
    assert_eq!(
        find(&idx, &repo, &g7, "queue_first"),
        ["app/first.py"],
        "pr-7 holds pr-11"
    );
    assert_eq!(find(&idx, &repo, &g7, "queued_handler"), ["app/server.py"]);
    assert!(find(&idx, &repo, &g7, "old_handler").is_empty());
    let main_gen = generation_of(&idx, "refs/heads/main").unwrap();
    assert_eq!(
        find(&idx, &repo, &main_gen, "old_handler"),
        ["app/server.py"],
        "main is untouched"
    );

    // Unchanged entries are not rebuilt.
    let again = cerag_catalog::queue::update_queue(&repo, &idx.store, &idx.catalog, &queue_opts()).unwrap();
    assert_eq!(
        again
            .entries
            .iter()
            .map(|p| p.generation.clone())
            .collect::<Vec<_>>(),
        [g11.clone(), g7.clone()]
    );

    // pr-11 merges: main moves to its commit and its branch goes; pr-7 remains.
    git(&src, &["merge", "-q", "--ff-only", &one]);
    git(&src, &["branch", "-D", "gh-readonly-queue/main/pr-11-aaaa111"]);
    let r = cerag_catalog::queue::update_queue(&repo, &idx.store, &idx.catalog, &queue_opts()).unwrap();
    assert_eq!(r.entries.len(), 1);
    assert_eq!(r.removed, ["queue/main/pr-11"]);
    assert!(generation_of(&idx, "queue/main/pr-11").is_none());
    assert!(generation_of(&idx, "queue/main/pr-7").is_some());

    // The queue drains: every queue ref goes.
    git(&src, &["merge", "-q", "--ff-only", &two]);
    git(&src, &["branch", "-D", "gh-readonly-queue/main/pr-7-bbbb222"]);
    let r = cerag_catalog::queue::update_queue(&repo, &idx.store, &idx.catalog, &queue_opts()).unwrap();
    assert!(r.entries.is_empty());
    assert!(
        r.removed.contains(&"queue/main".to_string()) && r.removed.contains(&"queue/main/pr-7".to_string()),
        "{r:?}"
    );
    assert!(generation_of(&idx, "queue/main").is_none());
}

#[test]
fn a_queue_entry_that_does_not_build_on_the_one_ahead_is_left_out() {
    let (_t, src, repo, idx) = setup();
    let main = rev(&src, "main");
    git(&src, &["checkout", "-q", "-b", "gh-readonly-queue/main/pr-1-aa"]);
    write(&src, "a.py", "A = 1\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    git(
        &src,
        &["checkout", "-q", "-b", "gh-readonly-queue/main/pr-2-bb", &main],
    );
    write(&src, "b.py", "B = 2\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "two, rebuilt apart"]);
    git(&src, &["checkout", "-q", "main"]);
    let r = cerag_catalog::queue::update_queue(&repo, &idx.store, &idx.catalog, &queue_opts()).unwrap();
    assert_eq!(r.entries.len(), 1, "{r:?}");
    assert_eq!(r.entries[0].entry.number, 1);
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("pr-2-bb") && w.contains("does not build on")),
        "{r:?}"
    );
}
