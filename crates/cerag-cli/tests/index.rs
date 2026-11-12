//! End-to-end tests for `cerag index`, `generations`, `rollback` and `gc`, including a real process kill
//! during publish.

use std::path::Path;
use std::process::Command;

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

fn cerag(home: &Path, args: &[&str], crash: bool) -> (bool, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_cerag"));
    c.args(args).env("CERAG_HOME", home).env_remove("CERAG_LOG");
    if crash {
        c.env("CERAG_TEST_CRASH_BEFORE_COMMIT", "1");
    }
    let out = c.output().unwrap();
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

fn generation_of(line: &str) -> String {
    line.split_whitespace().nth(1).unwrap().to_string()
}

#[test]
fn index_rollback_and_a_killed_publish() {
    let tmp = tempfile::tempdir().unwrap();
    let (src, home) = (tmp.path().join("src"), tmp.path().join("home"));
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("a.rs"), "fn a() {}\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let s = src.to_str().unwrap();
    let args = [
        "index",
        s,
        "--rev",
        "main",
        "--ref",
        "refs/heads/main",
        "--name",
        "t",
    ];

    let (ok, out) = cerag(&home, &args, false);
    assert!(ok && out.starts_with("published g-"), "{out}");
    let g1 = generation_of(&out);
    let (ok, out) = cerag(&home, &args, false);
    assert!(
        ok && out.starts_with("unchanged ") && generation_of(&out) == g1,
        "{out}"
    );

    std::fs::write(src.join("b.rs"), "fn b() {}\n").unwrap();
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "two"]);

    // Kill the process inside the publish transaction: the ref must still serve g1.
    let (ok, out) = cerag(&home, &args, true);
    assert!(!ok, "the crash hook did not fire: {out}");
    let (_, listing) = cerag(&home, &["generations", "--name", "t"], false);
    assert!(
        listing.contains(&format!("ref refs/heads/main -> {g1} (v1)")),
        "{listing}"
    );
    assert_eq!(
        listing.matches("  g-").count(),
        1,
        "half-published generation visible: {listing}"
    );

    let (ok, out) = cerag(&home, &args, false);
    assert!(ok && out.starts_with("published "), "{out}");
    let g2 = generation_of(&out);
    assert_ne!(g1, g2);

    let (ok, out) = cerag(
        &home,
        &["rollback", "--name", "t", "--ref", "refs/heads/main"],
        false,
    );
    assert!(ok && out.contains(&format!("-> {g1} (v3)")), "{out}");

    let (ok, out) = cerag(&home, &["gc", "--keep", "5", "--grace-secs", "0"], false);
    assert!(ok && out.contains("kept 2 generations"), "{out}");
    let (_, listing) = cerag(&home, &["generations", "--name", "t"], false);
    assert!(listing.contains(&g1) && listing.contains(&g2), "{listing}");
}

#[test]
fn bad_arguments_are_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (ok, out) = cerag(tmp.path(), &["rollback", "--name", "t"], false);
    assert!(!ok && out.contains("--ref"), "{out}");
    let (ok, out) = cerag(tmp.path(), &["index", "--bogus", "x"], false);
    assert!(!ok && out.contains("unknown option"), "{out}");
    let (ok, _) = cerag(tmp.path(), &["index", tmp.path().to_str().unwrap()], false);
    assert!(!ok, "a directory that is not a repository is refused");
}
