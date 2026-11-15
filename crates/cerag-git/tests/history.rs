//! Log, blame and lag counting for the `history` tool and freshness (BP-11).

use cerag_git::{LogQuery, Repo, iso_utc};
use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str], date: &str) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=Ada",
            "-c",
            "user.email=ada@t.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn log_follows_renames_and_blame_groups_lines() {
    let tmp = tempfile::tempdir().unwrap();
    let d = tmp.path();
    git(d, &["init", "-q", "-b", "main"], "2026-01-01T00:00:00Z");
    std::fs::write(d.join("a.txt"), "one\ntwo\n").unwrap();
    git(d, &["add", "-A"], "2026-01-01T00:00:00Z");
    git(d, &["commit", "-qm", "first\n\nbody"], "2026-01-01T00:00:00Z");
    let first = git(d, &["rev-parse", "HEAD"], "");
    git(d, &["mv", "a.txt", "b.txt"], "2026-01-02T00:00:00Z");
    std::fs::write(d.join("b.txt"), "one\ntwo\nthree\n").unwrap();
    git(d, &["add", "-A"], "2026-01-02T00:00:00Z");
    git(d, &["commit", "-qm", "rename and grow"], "2026-01-02T00:00:00Z");
    let head = git(d, &["rev-parse", "HEAD"], "");
    let repo = Repo::open(d).unwrap();

    let q = LogQuery {
        path: Some("b.txt"),
        follow: true,
        max: 10,
        since: None,
        until: None,
    };
    let log = repo.log(&head, &q).unwrap();
    let got: Vec<(&str, &str, &str)> = log
        .iter()
        .map(|e| (e.id.as_str(), e.subject.as_str(), e.path.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (head.as_str(), "rename and grow", "b.txt"),
            (first.as_str(), "first", "a.txt")
        ]
    );
    assert_eq!(log[0].author, "Ada");
    let since = repo
        .log(
            &head,
            &LogQuery {
                since: Some("2026-01-01T12:00:00Z"),
                ..q
            },
        )
        .unwrap();
    assert_eq!(since.len(), 1);
    assert!(
        repo.log(
            &head,
            &LogQuery {
                since: Some("--all"),
                ..q
            }
        )
        .is_err()
    );

    let blame = repo.blame(&head, "b.txt", 1, 3).unwrap();
    assert_eq!(blame.len(), 2, "{blame:?}");
    assert_eq!((blame[0].start_line, blame[0].end_line), (1, 2));
    assert_eq!(
        (blame[0].commit.as_str(), blame[0].path.as_str()),
        (first.as_str(), "a.txt")
    );
    assert_eq!((blame[1].start_line, blame[1].end_line), (3, 3));
    assert_eq!(blame[1].summary, "rename and grow");
    assert_eq!(iso_utc(blame[1].time), "2026-01-02T00:00:00Z");

    let between = repo.commits_between(&first, &head, 10).unwrap();
    assert_eq!(between, [(head.clone(), 1_767_312_000)]);
    assert!(
        repo.commits_between("HEAD~1", &head, 10).is_err(),
        "only commit IDs"
    );
}

#[test]
fn iso_dates() {
    assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
    assert_eq!(iso_utc(951_782_400), "2000-02-29T00:00:00Z");
    assert_eq!(iso_utc(1_794_548_839), "2026-11-13T05:47:19Z");
}

#[test]
fn changes_list_files_with_renames_and_blobs() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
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
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\nfour\nfive\nsix\n").unwrap();
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "first"]);
    git(&["mv", "a.txt", "c.txt"]);
    std::fs::write(dir.join("b.txt"), "b2\n").unwrap();
    git(&["commit", "-q", "-am", "rename and edit"]);
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    git(&["commit", "-q", "-am", "delete"]);
    let repo = cerag_git::Repo::open(dir).unwrap();
    let head = repo.resolve("HEAD").unwrap();
    let c = repo.changes(&head, None, 10).unwrap();
    assert_eq!(
        c.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(),
        ["delete", "rename and edit", "first"]
    );
    let d = &c[0].files[0];
    assert_eq!(
        (d.status, d.path.as_str(), d.new_blob.as_str()),
        ('D', "b.txt", cerag_git::NULL_OID)
    );
    let mut second: Vec<_> = c[1]
        .files
        .iter()
        .map(|f| (f.status, f.path.clone(), f.old_path.clone(), f.similarity))
        .collect();
    second.sort();
    assert_eq!(
        second,
        [
            ('M', "b.txt".into(), None, None),
            ('R', "c.txt".into(), Some("a.txt".into()), Some(100))
        ]
    );
    assert_eq!(c[2].files.len(), 2);
    assert!(c[2].parents.is_empty() && c[1].parents.len() == 1);
    // Followed across the rename.
    let followed = repo.changes(&head, Some("c.txt"), 10).unwrap();
    assert_eq!(
        followed.iter().map(|c| c.subject.as_str()).collect::<Vec<_>>(),
        ["rename and edit", "first"]
    );
}
