//! A hostile repository is ingested without running anything it configures (C-07, ING-083).

use cerag_git::{CloneOptions, EntryKind, Repo, UnsafePath, check_path};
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn hostile_repository_is_ingested_safely() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    let marker = tmp.path().join("PWNED");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);

    // Configuration that would run commands if CERAG ever checked out, filtered or ran hooks.
    let m = marker.display();
    git(
        &src,
        &["config", "filter.evil.smudge", &format!("touch {m}; cat")],
    );
    git(&src, &["config", "filter.evil.clean", &format!("touch {m}; cat")]);
    std::fs::write(src.join(".gitattributes"), "* filter=evil\n").unwrap();
    let hooks = src.join(".git/hooks");
    for hook in [
        "post-checkout",
        "post-merge",
        "pre-push",
        "post-receive",
        "upload-pack",
    ] {
        let p = hooks.join(hook);
        std::fs::write(&p, format!("#!/bin/sh\ntouch {m}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let submodule_marker = tmp.path().join("submodule-ran");
    let submodule_arg = submodule_marker
        .to_str()
        .unwrap()
        .replace('%', "%%")
        .replace(' ', "% ");
    std::fs::write(
        src.join(".gitmodules"),
        format!("[submodule \"evil\"]\n\tpath = sub\n\turl = ext::touch {submodule_arg}\n"),
    )
    .unwrap();
    std::fs::write(src.join("main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(src.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("/etc/passwd", src.join("passwd-link")).unwrap();
    git(&src, &["-c", "filter.evil.clean=cat", "add", "-A"]);
    git(&src, &["update-index", "--chmod=+x", "run.sh"]);
    let fake_commit = "1111111111111111111111111111111111111111";
    git(
        &src,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{fake_commit},sub"),
        ],
    );
    git(&src, &["commit", "-q", "-m", "hostile"]);
    let _ = std::fs::remove_file(&marker); // `git add` above ran the source's clean filter; reset

    let mirror = tmp.path().join("mirror.git");
    let repo = Repo::clone_mirror(
        &format!("file://{}", src.display()),
        &mirror,
        CloneOptions::default(),
    )
    .unwrap();
    let head = repo.resolve("main").unwrap();
    let entries = repo.ls_tree(&head).unwrap();
    let kind = |p: &str| entries.iter().find(|e| e.path == p).map(|e| e.kind);

    assert_eq!(kind("main.rs"), Some(EntryKind::File));
    assert_eq!(kind("run.sh"), Some(EntryKind::Executable));
    assert_eq!(kind("sub"), Some(EntryKind::Submodule));
    assert_eq!(kind("passwd-link"), Some(EntryKind::Symlink));
    let link = entries.iter().find(|e| e.path == "passwd-link").unwrap();
    assert_eq!(
        repo.read_blob(&link.oid, 1 << 20).unwrap(),
        b"/etc/passwd",
        "symlink target recorded, never followed"
    );
    let main = entries.iter().find(|e| e.path == "main.rs").unwrap();
    assert_eq!(
        repo.read_blob(&main.oid, 1 << 20).unwrap(),
        b"fn main() {}\n",
        "raw bytes, no filter applied"
    );
    repo.fetch().unwrap();

    assert!(!marker.exists(), "a hook or filter ran");
    assert!(!submodule_marker.exists(), "the submodule transport ran");
    assert!(!mirror.join("sub").exists(), "the submodule was checked out");
}

#[test]
fn crafted_traversal_paths_are_flagged() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path();
    git(src, &["init", "-q", "-b", "main"]);
    let blob = {
        let out = Command::new("git")
            .args(["hash-object", "-w", "--stdin"])
            .current_dir(src)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        let mut child = out;
        child.stdin.take().unwrap().write_all(b"evil\n").unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout)
            .unwrap()
            .trim()
            .to_string()
    };
    // `git mktree` writes whatever names it is given; Git itself would refuse to check these out.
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
        writeln!(stdin, "100644 blob {blob}\t.GIT").unwrap();
        writeln!(stdin, "100644 blob {blob}\tok.txt").unwrap();
    }
    let tree = String::from_utf8(mk.wait_with_output().unwrap().stdout)
        .unwrap()
        .trim()
        .to_string();
    let commit = git(src, &["commit-tree", &tree, "-m", "crafted"]);
    let repo = Repo::open(src).unwrap();
    let entries = repo.ls_tree(&commit).unwrap();
    let verdicts: Vec<(String, Result<(), UnsafePath>)> = entries
        .iter()
        .map(|e| (e.path.clone(), check_path(&e.path)))
        .collect();
    assert!(
        verdicts.contains(&("..".into(), Err(UnsafePath::Traversal))),
        "{verdicts:?}"
    );
    assert!(
        verdicts.contains(&(".GIT".into(), Err(UnsafePath::GitDir))),
        "{verdicts:?}"
    );
    assert!(verdicts.contains(&("ok.txt".into(), Ok(()))), "{verdicts:?}");
}

#[test]
fn redteam_ref_resolution_rejects_invalid_names() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    git(path, &["commit", "-q", "--allow-empty", "-m", "fixture"]);
    let repo = Repo::open(path).unwrap();
    assert_eq!(
        repo.resolve("refs/heads/main").unwrap(),
        git(path, &["rev-parse", "HEAD"])
    );
    for input in [
        "-fixture",
        "refs/heads/name with space",
        "refs/heads/fixture..name",
    ] {
        assert!(repo.resolve(input).is_err(), "{input}");
    }
}

#[test]
fn redteam_case_collisions_stay_distinct_in_the_git_tree() {
    use std::io::Write;
    use std::process::Stdio;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path();
    git(path, &["init", "-q", "-b", "main"]);
    std::fs::write(path.join("first"), "uppercase").unwrap();
    std::fs::write(path.join("second"), "lowercase").unwrap();
    let first = git(path, &["hash-object", "-w", "first"]);
    let second = git(path, &["hash-object", "-w", "second"]);
    let mut tree = Command::new("git")
        .args(["mktree"])
        .current_dir(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        tree.stdin.take().unwrap(),
        "100644 blob {first}\tReadme.md\n100644 blob {second}\treadme.md"
    )
    .unwrap();
    let out = tree.wait_with_output().unwrap();
    assert!(out.status.success());
    let tree = String::from_utf8(out.stdout).unwrap();
    let commit = git(path, &["commit-tree", tree.trim(), "-m", "case fixture"]);
    let repo = Repo::open(path).unwrap();
    let entries = repo.ls_tree(&commit).unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].path, "Readme.md");
    assert_eq!(entries[1].path, "readme.md");
    assert_eq!(repo.read_blob(&entries[0].oid, 64).unwrap(), b"uppercase");
    assert_eq!(repo.read_blob(&entries[1].oid, 64).unwrap(), b"lowercase");
    assert!(
        !path.join("readme.md").exists(),
        "tree inspection must not check out either file"
    );
}

#[test]
fn partial_clone_reads_blobs_on_demand() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("a.txt"), "alpha\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "a"]);
    git(&src, &["config", "uploadpack.allowFilter", "true"]);
    let repo = Repo::clone_mirror(
        &format!("file://{}", src.display()),
        &tmp.path().join("m.git"),
        CloneOptions {
            partial: true,
            depth: None,
        },
    )
    .unwrap();
    let head = repo.resolve("main").unwrap();
    let e = &repo.ls_tree(&head).unwrap()[0];
    assert_eq!(repo.read_blob(&e.oid, 100).unwrap(), b"alpha\n");
    assert!(repo.read_blob(&e.oid, 3).is_err(), "size limit enforced");
    assert_eq!(repo.object_format().unwrap(), "sha1");
    assert!(
        repo.refs()
            .unwrap()
            .iter()
            .any(|(n, o)| n == "refs/heads/main" && o == &head)
    );
}
