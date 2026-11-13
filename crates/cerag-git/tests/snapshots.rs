//! Snapshot commits and restore (ING-091, INC-093): byte-exact round trips, the user's index and
//! branches untouched, snapshot refs never pushed by standard remotes.

use cerag_git::Repo;
use cerag_git::worktree::{ChangeKind, changes, push_risks, restore, snapshot, snapshots};
use std::collections::BTreeMap;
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
            "-c",
            "protocol.file.allow=always",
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
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Every non-ignored file under `root` (outside `.git`) with its bytes and mode.
fn tree_state(root: &Path) -> BTreeMap<String, (Vec<u8>, String)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let p = e.path();
            if p.file_name().unwrap() == ".git" {
                continue;
            }
            let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&p).unwrap();
            if meta.file_type().is_symlink() {
                out.insert(
                    rel,
                    (
                        std::fs::read_link(&p)
                            .unwrap()
                            .to_string_lossy()
                            .into_owned()
                            .into_bytes(),
                        "link".into(),
                    ),
                );
            } else if meta.is_dir() {
                stack.push(p);
            } else {
                #[cfg(unix)]
                let mode = {
                    use std::os::unix::fs::PermissionsExt;
                    if meta.permissions().mode() & 0o111 != 0 {
                        "exec"
                    } else {
                        "file"
                    }
                };
                #[cfg(not(unix))]
                let mode = "file";
                out.insert(rel, (std::fs::read(&p).unwrap(), mode.into()));
            }
        }
    }
    out
}

fn setup() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir_all(src.join("lib")).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("lib/a.rs"), "fn a() {}\n").unwrap();
    std::fs::write(src.join("gone.txt"), "will be deleted\n").unwrap();
    std::fs::write(src.join(".gitignore"), "target/\n").unwrap();
    // A clean filter that would change content if anything ran it.
    std::fs::write(src.join(".gitattributes"), "*.rs filter=shout\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "base"]);
    git(&src, &["config", "filter.shout.clean", "tr a-z A-Z"]);
    (tmp, src)
}

fn dirty(src: &Path) {
    std::fs::write(src.join("lib/a.rs"), "fn a() { changed(); }\r\n").unwrap();
    std::fs::remove_file(src.join("gone.txt")).unwrap();
    std::fs::create_dir_all(src.join("new/deep")).unwrap();
    std::fs::write(src.join("new/deep/b.bin"), [0u8, 159, 146, 150, 255, 0, 13, 10]).unwrap();
    std::fs::write(src.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(src.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("lib/a.rs", src.join("link")).unwrap();
    }
    std::fs::create_dir_all(src.join("target")).unwrap();
    std::fs::write(src.join("target/ignored.o"), "ignored\n").unwrap();
}

#[test]
fn changes_cover_modified_deleted_and_untracked() {
    let (_t, src) = setup();
    dirty(&src);
    let repo = Repo::open(&src).unwrap();
    let head = repo.resolve("HEAD").unwrap();
    let c = changes(&repo, &head).unwrap();
    let kinds: BTreeMap<&str, ChangeKind> = c.iter().map(|c| (c.path.as_str(), c.kind)).collect();
    assert_eq!(kinds["lib/a.rs"], ChangeKind::Modified);
    assert_eq!(kinds["gone.txt"], ChangeKind::Deleted);
    assert_eq!(kinds["new/deep/b.bin"], ChangeKind::Untracked);
    assert!(
        !kinds.contains_key("target/ignored.o"),
        "ignored files are not changes"
    );
    // Hashed without filters: the blob is the raw bytes.
    let a = c
        .iter()
        .find(|c| c.path == "lib/a.rs")
        .unwrap()
        .entry
        .as_ref()
        .unwrap();
    assert_eq!(
        repo.read_blob(&a.oid, 1 << 20).unwrap(),
        b"fn a() { changed(); }\r\n"
    );
}

#[test]
fn snapshot_and_restore_round_trip_byte_exact() {
    let (_t, src) = setup();
    dirty(&src);
    let repo = Repo::open(&src).unwrap();
    let status_before = git(&src, &["status", "--porcelain"]);
    let staged_before = git(&src, &["diff", "--cached", "--name-only"]);
    let branches_before = git(&src, &["for-each-ref", "refs/heads", "refs/tags"]);
    let wanted = tree_state(&src);

    let snap = snapshot(&repo, "default", "checkpoint 1").unwrap();
    assert_eq!(snap.seq, 1);
    assert!(snap.reference.starts_with("refs/cerag/snapshots/default/"));
    assert_eq!(
        git(&src, &["rev-parse", &format!("{}^", snap.commit)]).trim(),
        repo.resolve("HEAD").unwrap(),
        "parent is HEAD"
    );
    // The user's index, staging area and branches are untouched.
    assert_eq!(git(&src, &["status", "--porcelain"]), status_before);
    assert_eq!(git(&src, &["diff", "--cached", "--name-only"]), staged_before);
    assert_eq!(
        git(&src, &["for-each-ref", "refs/heads", "refs/tags"]),
        branches_before
    );

    // Wreck the working tree, then restore.
    std::fs::write(src.join("lib/a.rs"), "garbage").unwrap();
    std::fs::remove_dir_all(src.join("new")).unwrap();
    std::fs::write(src.join("extra.txt"), "added after the snapshot\n").unwrap();
    std::fs::write(src.join("gone.txt"), "came back\n").unwrap();
    let r = restore(&repo, "default", &snap.commit).unwrap();
    assert_eq!(r.safety.seq, 2, "the state before restore is snapshotted first");
    let mut got = tree_state(&src);
    got.remove("target/ignored.o");
    let mut want = wanted.clone();
    want.remove("target/ignored.o");
    assert_eq!(got, want, "restore is byte-exact");
    assert!(
        src.join("target/ignored.o").exists(),
        "ignored files are left alone"
    );

    // The safety snapshot restores the wrecked state.
    restore(&repo, "default", &r.safety.commit).unwrap();
    assert_eq!(std::fs::read(src.join("lib/a.rs")).unwrap(), b"garbage");
    assert!(src.join("extra.txt").exists() && !src.join("new").exists());
    assert_eq!(snapshots(&repo, "default").unwrap().len(), 3);
    assert!(
        snapshot(&repo, "../evil", "x").is_err(),
        "workspace names are checked"
    );
}

#[test]
fn snapshot_refs_are_never_pushed_by_standard_remotes() {
    let (t, src) = setup();
    let remote = t.path().join("remote.git");
    git(t.path(), &["init", "-q", "--bare", remote.to_str().unwrap()]);
    git(&src, &["remote", "add", "origin", remote.to_str().unwrap()]);
    // An existing remote already has the branch; only then are "matching" and tag pushes meaningful.
    git(&src, &["push", "-q", "origin", "main"]);
    dirty(&src);
    let repo = Repo::open(&src).unwrap();
    snapshot(&repo, "default", "checkpoint").unwrap();
    assert!(push_risks(&repo).unwrap().is_empty());
    for args in [
        vec![
            "-c",
            "push.default=current",
            "push",
            "--dry-run",
            "--porcelain",
            "origin",
        ],
        vec![
            "-c",
            "push.default=matching",
            "push",
            "--dry-run",
            "--porcelain",
            "origin",
        ],
        vec!["push", "--dry-run", "--porcelain", "origin", "main"],
        vec!["push", "--dry-run", "--porcelain", "--all", "origin"],
        vec!["push", "--dry-run", "--porcelain", "--tags", "origin"],
        vec![
            "push",
            "--dry-run",
            "--porcelain",
            "--follow-tags",
            "origin",
            "main",
        ],
    ] {
        let out = git(&src, &args);
        assert!(
            !out.contains("refs/cerag"),
            "{args:?} would push a snapshot:\n{out}"
        );
    }
    // A mirror remote would, and is reported.
    git(
        &src,
        &[
            "remote",
            "add",
            "--mirror=push",
            "backup",
            remote.to_str().unwrap(),
        ],
    );
    let risks = push_risks(&repo).unwrap();
    assert!(
        risks.iter().any(|r| r.contains("remote.backup.mirror")),
        "{risks:?}"
    );
    let out = git(&src, &["push", "--dry-run", "--porcelain", "backup"]);
    assert!(
        out.contains("refs/cerag/snapshots"),
        "the mirror case the warning is for"
    );
}
