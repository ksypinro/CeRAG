//! History mining on a real repository: syntax-level diffs, symbol history across renames and moves,
//! and co-change coupling (BP-16 exit criterion: history follows renames in all fixtures).

use cerag_facts::FactSegment;
use cerag_git::Repo;
use cerag_history::{Change, CoChange, cochange::DEFAULT_BULK, diff, symbol_history};
use cerag_parse::{Job, Overrides, Registry, worker::run_job};
use std::path::Path;

fn parse(path: &str, bytes: &[u8]) -> Option<FactSegment> {
    let reg = Registry::builtin();
    let lang = reg.detect(path, Some(bytes), &Overrides::default())?.name.clone();
    run_job(&Job {
        path: path.into(),
        language: Some(lang),
        bytes: bytes.to_vec(),
        occurrences: false,
        timeout_ms: 5_000,
    })
    .ok()
}

fn git(dir: &Path, args: &[&str]) {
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
}

fn commit(dir: &Path, files: &[(&str, Option<&str>)], msg: &str) {
    for (p, body) in files {
        let path = dir.join(p);
        match body {
            Some(b) => {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b).unwrap();
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
}

const STORE_1: &str =
    "class Store:\n    def add(self, item):\n        return item\n\n    def size(self):\n        return 0\n";
const STORE_2: &str = "class Store:\n    def add(self, item):\n        return [item]\n\n    def size(self):\n        return 0\n";
const STORE_3: &str = "class Store:\n    def add(self, item):\n        return   [item]\n\n    def size(self):\n        return 0\n";
const STORE_4: &str = "class Store:\n    def add(self, item, count=1):\n        return   [item]\n\n    def size(self):\n        return 0\n";
const STORE_5: &str = "class Store:\n    def insert(self, item, count=1):\n        return   [item]\n\n    def size(self):\n        return 0\n";

#[test]
fn syntax_diffs_classify_each_change() {
    let d = |a: &str, b: &str| {
        let (fa, fb) = (
            parse("s.py", a.as_bytes()).unwrap(),
            parse("s.py", b.as_bytes()).unwrap(),
        );
        diff(Some((a.as_bytes(), &fa)), Some((b.as_bytes(), &fb)))
            .into_iter()
            .map(|c| (c.qualified, c.change))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        d(STORE_1, STORE_2),
        [("Store.add".to_string(), Change::Body)],
        "the class is not reported for its method"
    );
    assert_eq!(
        d(STORE_2, STORE_3),
        [("Store.add".to_string(), Change::Formatting)]
    );
    assert_eq!(
        d(STORE_3, STORE_4),
        [("Store.add".to_string(), Change::Signature)]
    );
    assert_eq!(
        d(STORE_4, STORE_5),
        [(
            "Store.insert".to_string(),
            Change::Renamed {
                from: "Store.add".into()
            }
        )]
    );
    assert!(d(STORE_1, STORE_1).is_empty());
    let added = format!("{STORE_1}\n\ndef helper():\n    pass\n");
    assert_eq!(d(STORE_1, &added), [("helper".to_string(), Change::Added)]);
    assert_eq!(d(&added, STORE_1), [("helper".to_string(), Change::Removed)]);
}

fn repo() -> (tempfile::TempDir, Repo, String) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    git(&dir, &["init", "-q", "-b", "main"]);
    commit(
        &dir,
        &[
            ("app/store.py", Some(STORE_1)),
            ("app/util.py", Some("def helper():\n    return 42\n")),
            ("README.md", Some("x\n")),
        ],
        "create the store",
    );
    commit(
        &dir,
        &[
            ("app/store.py", Some(STORE_2)),
            ("app/api.py", Some("from .store import Store\n")),
        ],
        "store returns a list",
    );
    commit(&dir, &[("app/store.py", Some(STORE_3))], "reformat");
    commit(
        &dir,
        &[
            ("app/store.py", Some(STORE_4)),
            ("app/api.py", Some("from .store import Store\n\nS = Store()\n")),
        ],
        "add count",
    );
    // A file rename (with a small edit, so Git still detects it) and a method rename in one commit.
    git(&dir, &["mv", "app/store.py", "app/storage.py"]);
    commit(
        &dir,
        &[
            ("app/storage.py", Some(STORE_5)),
            ("app/api.py", Some("from .storage import Store\n\nS = Store()\n")),
        ],
        "rename the module and add to insert",
    );
    // A function moved between files.
    commit(
        &dir,
        &[
            ("app/util.py", Some("\n")),
            ("app/tools.py", Some("def helper():\n    return 42\n")),
        ],
        "move helper",
    );
    // A bulk commit: excluded from coupling.
    let bulk: Vec<(String, String)> = (0..DEFAULT_BULK + 5)
        .map(|i| (format!("gen/f{i}.txt"), format!("{i}\n")))
        .collect();
    let files: Vec<(&str, Option<&str>)> = bulk.iter().map(|(p, b)| (p.as_str(), Some(b.as_str()))).collect();
    let mut with_storage = files.clone();
    with_storage.push(("app/storage.py", Some(STORE_5)));
    commit(&dir, &with_storage, "generated");
    let repo = Repo::open(&dir).unwrap();
    let head = repo.resolve("HEAD").unwrap();
    (tmp, repo, head)
}

#[test]
fn symbol_history_follows_renames_of_the_symbol_and_its_file() {
    let (_t, repo, head) = repo();
    let ev = symbol_history(&repo, &head, "app/storage.py", "Store.insert", 20, 100, &parse).unwrap();
    let got: Vec<(String, String, String)> = ev
        .iter()
        .map(|e| (e.subject.clone(), e.path.clone(), e.change.name().to_string()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "rename the module and add to insert".to_string(),
                "app/storage.py".to_string(),
                "renamed".to_string()
            ),
            ("add count".into(), "app/store.py".into(), "signature".into()),
            ("reformat".into(), "app/store.py".into(), "formatting".into()),
            (
                "store returns a list".into(),
                "app/store.py".into(),
                "body".into()
            ),
            ("create the store".into(), "app/store.py".into(), "added".into()),
        ]
    );
    assert_eq!(ev[0].qualified, "Store.insert");
    assert_eq!(ev[1].qualified, "Store.add", "the old name before the rename");
}

#[test]
fn symbol_history_follows_moves_between_files() {
    let (_t, repo, head) = repo();
    let ev = symbol_history(&repo, &head, "app/tools.py", "helper", 20, 100, &parse).unwrap();
    let got: Vec<(String, String)> = ev
        .iter()
        .map(|e| (e.path.clone(), e.change.name().to_string()))
        .collect();
    assert_eq!(
        got,
        [
            ("app/tools.py".to_string(), "moved".to_string()),
            ("app/util.py".into(), "added".into())
        ]
    );
    assert_eq!(
        ev[0].change,
        Change::Moved {
            from: "app/util.py".into()
        }
    );
}

#[test]
fn file_history_lists_symbol_changes_per_commit_across_renames() {
    let (_t, repo, head) = repo();
    let ev = cerag_history::file_history(&repo, &head, "app/storage.py", 100, &parse).unwrap();
    let subjects: Vec<&str> = ev.iter().map(|e| e.subject.as_str()).collect();
    assert_eq!(subjects.first(), Some(&"rename the module and add to insert"));
    assert_eq!(subjects.last(), Some(&"create the store"));
    assert_eq!(ev[0].path, "app/storage.py");
    assert_eq!(ev[0].old_path, "app/store.py");
    assert!(
        ev.iter().skip(1).all(|e| e.path == "app/store.py"),
        "older commits use the old name"
    );
    let first = ev.last().unwrap();
    assert!(
        first.changes.iter().all(|c| c.change == Change::Added),
        "{:?}",
        first.changes
    );
}

#[test]
fn cochange_follows_renames_and_skips_bulk_commits() {
    let (_t, repo, head) = repo();
    let commits = repo.changes(&head, None, 100).unwrap();
    let c = CoChange::mine(&commits, DEFAULT_BULK);
    assert_eq!(c.bulk_skipped, 1);
    assert_eq!(
        c.current("app/store.py"),
        "app/storage.py",
        "old names map to the current one"
    );
    // storage.py (formerly store.py) changed in 5 counted commits; api.py with it in 3.
    assert_eq!(c.changes_of("app/storage.py"), 5);
    let coupled = c.coupled("app/storage.py", 1);
    assert_eq!(coupled[0].path, "app/api.py");
    assert_eq!(coupled[0].support, 3);
    assert!(
        (coupled[0].confidence - 0.6).abs() < 1e-9,
        "{}",
        coupled[0].confidence
    );
    assert!(
        coupled.iter().all(|x| !x.path.starts_with("gen/")),
        "bulk commits do not couple"
    );
    assert_eq!(c.renames.len(), 1);
    assert_eq!(
        (c.renames[0].from.as_str(), c.renames[0].to.as_str()),
        ("app/store.py", "app/storage.py")
    );
}
