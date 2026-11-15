//! The change tools (BP-16): `tests`, `impact`, and `history` modes `diff` and `cochange`.

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_tools::envelope::{Data, Envelope};
use fixture::{engine, git, ok, opts, write};
use serde_json::json;

/// A Python project with tests, owners and a few commits of history.
fn project() -> (tempfile::TempDir, cerag_tools::Engine) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "shop/__init__.py", "");
    write(
        &src,
        "shop/store.py",
        "class Store:\n    def add(self, item):\n        return item\n",
    );
    write(
        &src,
        "shop/api.py",
        "from .store import Store\n\n\ndef create(item):\n    return Store().add(item)\n",
    );
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "create the shop"]);
    write(
        &src,
        "shop/store.py",
        "class Store:\n    def add(self, item):\n        return [item]\n",
    );
    write(
        &src,
        "shop/api.py",
        "from .store import Store\n\n\ndef create(item):\n    return Store().add(item)[0]\n",
    );
    git(&src, &["commit", "-q", "-am", "store returns a list"]);
    write(
        &src,
        "shop/store.py",
        "class Store:\n    def add(self, item, count=1):\n        return [item] * count\n\n    def size(self):\n        return 0\n",
    );
    write(
        &src,
        "shop/api.py",
        "from .store import Store\n\n\ndef create(item):\n    return Store().add(item, 1)[0]\n\n\ndef bulk(items):\n    return [create(i) for i in items]\n",
    );
    write(
        &src,
        "tests/test_api.py",
        "from shop.api import create, bulk\n\n\ndef test_create():\n    assert create(1)\n\n\ndef test_bulk():\n    assert bulk([1])\n",
    );
    write(
        &src,
        "tests/test_store.py",
        "from shop.store import Store\n\n\ndef test_add():\n    assert Store().add(1)\n",
    );
    write(&src, ".github/CODEOWNERS", "* @org/all\n/shop/ @org/shop\n");
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "count and tests"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    let e = engine(idx, &src, "t");
    (tmp, e)
}

fn tests_listed(e: &Envelope) -> Vec<(String, f64, Vec<String>, Option<String>)> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Test { id, signals, run, .. } => {
                Some((id.clone(), it.score.unwrap_or(0.0), signals.clone(), run.clone()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn tests_are_ranked_with_signals_and_run_commands() {
    let (_t, e) = project();
    let r = ok(&e, "tests", json!({"symbol": "shop/store.py#Store.add"}));
    let got = tests_listed(&r);
    assert_eq!(got[0].0, "tests/test_store.py#test_add", "{got:?}");
    assert!(got[0].2[0].starts_with("calls it"), "{got:?}");
    assert_eq!(got[0].3.as_deref(), Some("pytest tests/test_store.py::test_add"));
    // Direct tests only by default: test_create reaches add through create.
    assert!(!got.iter().any(|g| g.0.ends_with("#test_create")), "{got:?}");
    let deep = tests_listed(&ok(
        &e,
        "tests",
        json!({"symbol": "shop/store.py#Store.add", "depth": 2}),
    ));
    let create = deep
        .iter()
        .find(|g| g.0 == "tests/test_api.py#test_create")
        .expect("a test of a caller");
    assert!(
        create.1 < deep[0].1,
        "a caller's test ranks below a direct one: {deep:?}"
    );
    assert!(
        create.2.iter().any(|s| s.contains("through shop/api.py#create")),
        "{create:?}"
    );
    let text = cerag_tools::render::envelope(&r);
    assert!(
        text.contains("run: pytest tests/test_store.py::test_add"),
        "{text}"
    );
}

#[test]
fn impact_lists_tests_owners_then_code_with_paths() {
    let (_t, e) = project();
    let r = ok(&e, "impact", json!({"symbol": "shop/store.py#Store.add"}));
    let kinds: Vec<&str> = r
        .results
        .iter()
        .map(|it| match &it.data {
            Data::Test { .. } => "test",
            Data::Owner { .. } => "owner",
            Data::Impact { .. } => "code",
            _ => "other",
        })
        .collect();
    let first_owner = kinds.iter().position(|k| *k == "owner").unwrap();
    let first_code = kinds.iter().position(|k| *k == "code").unwrap();
    assert!(kinds[..first_owner].iter().all(|k| *k == "test"), "{kinds:?}");
    assert!(
        kinds[first_owner..first_code].iter().all(|k| *k == "owner"),
        "{kinds:?}"
    );
    let tests: Vec<String> = tests_listed(&r).into_iter().map(|t| t.0).collect();
    for want in [
        "tests/test_store.py#test_add",
        "tests/test_api.py#test_create",
        "tests/test_api.py#test_bulk",
    ] {
        assert!(tests.contains(&want.to_string()), "{want} in {tests:?}");
    }
    let owners: Vec<(String, String)> = r
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Owner { owner, rule, .. } => Some((owner.clone(), rule.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        owners,
        [("@org/shop".to_string(), ".github/CODEOWNERS:2".to_string())]
    );
    let bulk = r
        .results
        .iter()
        .find_map(|it| match &it.data {
            Data::Impact {
                id,
                via,
                depth,
                owners,
                ..
            } if id == "shop/api.py#bulk" => Some((via.clone(), *depth, owners.clone())),
            _ => None,
        })
        .expect("bulk reaches add through create");
    assert_eq!(bulk.1, 2);
    assert_eq!(
        bulk.0,
        ["CALLS shop/api.py#create", "CALLS shop/store.py#Store.add"]
    );
    assert_eq!(bulk.2, ["@org/shop"]);
}

#[test]
fn history_diff_classifies_symbol_changes() {
    let (_t, e) = project();
    let r = ok(
        &e,
        "history",
        json!({"target": "shop/store.py#Store.add", "mode": "diff"}),
    );
    let got: Vec<(String, String)> = r
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::SymbolChange { subject, change, .. } => Some((subject.clone(), change.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        got,
        [
            ("count and tests".to_string(), "signature".to_string()),
            ("store returns a list".into(), "body".into()),
            ("create the shop".into(), "added".into()),
        ]
    );
    let file = ok(
        &e,
        "history",
        json!({"target": "shop/store.py", "mode": "diff", "limit": 3}),
    );
    let first: Vec<(String, String)> = file
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::SymbolChange {
                symbol,
                change,
                subject,
                ..
            } if subject == "count and tests" => Some((symbol.clone(), change.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(
        first,
        [
            ("Store.add".to_string(), "signature".to_string()),
            ("Store.size".into(), "added".into())
        ]
    );
    assert!(file.next_cursor.is_some(), "more changes than the limit");
}

#[test]
fn history_cochange_lists_files_that_change_together() {
    let (_t, e) = project();
    let r = ok(
        &e,
        "history",
        json!({"target": "shop/store.py", "mode": "cochange"}),
    );
    let got: Vec<(String, u32)> = r
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::CoChange { path, support, .. } => Some((path.clone(), *support)),
            _ => None,
        })
        .collect();
    assert_eq!(got.first(), Some(&("shop/api.py".to_string(), 3)), "{got:?}");
    assert!(
        r.notes.iter().any(|n| n.starts_with("mined 3 commits")),
        "{:?}",
        r.notes
    );
    // A second call reuses the mined commits (same HEAD).
    let again = ok(
        &e,
        "history",
        json!({"target": "shop/api.py", "mode": "cochange"}),
    );
    assert!(
        again
            .results
            .iter()
            .any(|it| matches!(&it.data, Data::CoChange { path, .. } if path == "shop/store.py"))
    );
}
