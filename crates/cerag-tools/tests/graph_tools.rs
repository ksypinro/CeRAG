//! The graph tools (BP-15): `references`, `graph`, `dependencies`, and `symbol`'s use counts.

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_tools::envelope::{Data, Envelope, ErrorCode};
use fixture::{call, engine, git, ok, opts, write};
use serde_json::json;

/// A small Python project with a hierarchy, cross-file calls and a package import.
fn project() -> (tempfile::TempDir, cerag_tools::Engine) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(
        &src,
        "pyproject.toml",
        "[project]\nname = \"shop\"\nversion = \"1.0\"\n",
    );
    write(&src, "shop/__init__.py", "");
    write(
        &src,
        "shop/store.py",
        "import json\n\n\nclass Storage:\n    def save(self, item):\n        raise NotImplementedError\n\n\nclass DiskStorage(Storage):\n    def save(self, item):\n        return json.dumps(item)\n\n\nclass Store:\n    def __init__(self):\n        self.backend = DiskStorage()\n\n    def add(self, item):\n        return self.backend.save(item)\n",
    );
    write(
        &src,
        "shop/api.py",
        "from .store import Store\n\n\ndef create(item):\n    s = Store()\n    return s.add(item)\n\n\ndef bulk(items):\n    return [create(i) for i in items]\n",
    );
    write(
        &src,
        "tests/test_api.py",
        "from shop.api import create, bulk\n\n\ndef test_create():\n    assert create(1)\n\n\ndef test_bulk():\n    assert bulk([1])\n",
    );
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    let e = engine(idx, &src, "t");
    (tmp, e)
}

fn uses(e: &Envelope) -> Vec<(String, u32, String, String)> {
    e.results
        .iter()
        .flat_map(|it| match &it.data {
            Data::References { uses, .. } => uses
                .iter()
                .map(|u| {
                    (
                        u.path.clone(),
                        u.line,
                        u.role.clone(),
                        u.from.clone().unwrap_or_default(),
                    )
                })
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

fn nodes(e: &Envelope) -> Vec<(String, String, u32)> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::GraphNode {
                id, relation, depth, ..
            } => Some((id.clone(), relation.clone(), *depth)),
            _ => None,
        })
        .collect()
}

#[test]
fn references_list_uses_with_role_tier_line_and_caller() {
    let (_t, e) = project();
    let r = ok(&e, "references", json!({"symbol": "shop/api.py#create"}));
    assert_eq!(
        uses(&r),
        [
            ("shop/api.py".into(), 10, "call".into(), "shop/api.py#bulk".into()),
            ("tests/test_api.py".into(), 1, "import".into(), "".into()),
            (
                "tests/test_api.py".into(),
                5,
                "call".into(),
                "tests/test_api.py#test_create".into()
            ),
        ]
    );
    // Each use carries its source line, as data.
    let text = cerag_tools::render::envelope(&r);
    assert!(
        text.contains(">   10 | return [create(i) for i in items]"),
        "{text}"
    );
    // Grouped by file: two groups.
    assert_eq!(r.results.len(), 2);
    // By enclosing symbol.
    let by = ok(
        &e,
        "references",
        json!({"symbol": "shop/api.py#create", "group_by": "symbol"}),
    );
    let groups: Vec<String> = by
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::References { group, .. } => Some(group.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        groups,
        [
            "shop/api.py#bulk",
            "tests/test_api.py",
            "tests/test_api.py#test_create"
        ]
    );
    // By project: the pyproject names it (BP-17's project graph).
    let by = ok(
        &e,
        "references",
        json!({"symbol": "shop/api.py#create", "group_by": "project"}),
    );
    assert!(matches!(&by.results[0].data, Data::References { group, .. } if group == "shop"));
    // Roles filter.
    let calls = ok(
        &e,
        "references",
        json!({"symbol": "shop/api.py#create", "roles": ["call"]}),
    );
    assert_eq!(uses(&calls).len(), 2);
}

#[test]
fn candidates_are_separate_and_counted_when_hidden() {
    let (_t, e) = project();
    // `s.add(item)`: `s` holds a Store, which the syntax does not track, so the use is a candidate.
    let r = ok(&e, "references", json!({"symbol": "shop/store.py#Store.add"}));
    assert!(uses(&r).is_empty());
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("candidate uses") && n.contains("min_tier=candidate")),
        "{:?}",
        r.notes
    );
    let c = ok(
        &e,
        "references",
        json!({"symbol": "shop/store.py#Store.add", "min_tier": "candidate"}),
    );
    assert!(
        matches!(&c.results[0].data, Data::References { group_by, uses, .. }
        if group_by == "file (candidates)" && uses[0].tier == "candidate" && uses[0].line == 6)
    );
}

#[test]
fn graph_follows_calls_hierarchy_and_imports_with_tiers_and_evidence() {
    let (_t, e) = project();
    let callers = ok(
        &e,
        "graph",
        json!({"symbol": "shop/api.py#create", "relation": "callers", "depth": 2}),
    );
    assert_eq!(
        nodes(&callers),
        [
            ("shop/api.py#bulk".into(), "CALLS".into(), 1),
            ("tests/test_api.py#test_create".into(), "CALLS".into(), 1),
            ("tests/test_api.py#test_bulk".into(), "CALLS".into(), 2),
        ]
    );
    assert!(
        matches!(&callers.results[0].data, Data::GraphNode { evidence, tier, .. }
        if evidence == "shop/api.py:10" && tier == "resolved")
    );
    let sup = ok(
        &e,
        "graph",
        json!({"name": "DiskStorage", "relation": "supertypes"}),
    );
    assert_eq!(
        nodes(&sup),
        [("shop/store.py#Storage".into(), "EXTENDS".into(), 1)]
    );
    let imp = ok(
        &e,
        "graph",
        json!({"symbol": "shop/store.py#Storage.save", "relation": "implementations"}),
    );
    assert_eq!(
        nodes(&imp),
        [("shop/store.py#DiskStorage.save".into(), "OVERRIDES".into(), 1)]
    );
    let over = ok(
        &e,
        "graph",
        json!({"symbol": "shop/store.py#DiskStorage.save", "relation": "overrides"}),
    );
    assert_eq!(
        nodes(&over),
        [("shop/store.py#Storage.save".into(), "OVERRIDES".into(), 1)]
    );
    let by = ok(
        &e,
        "graph",
        json!({"symbol": "shop/store.py", "relation": "imported_by"}),
    );
    assert_eq!(nodes(&by), [("shop/api.py".into(), "IMPORTS".into(), 1)]);
    // A depth limit says so.
    let shallow = ok(
        &e,
        "graph",
        json!({"symbol": "shop/api.py#create", "relation": "callers", "depth": 1}),
    );
    assert!(
        shallow.notes.iter().any(|n| n.contains("stopped at depth 1")),
        "{:?}",
        shallow.notes
    );
    // The edge's rule and evidence (GRA-082) are kept for `explain`.
    let callees = ok(
        &e,
        "graph",
        json!({"symbol": "shop/store.py#Store.add", "relation": "callees", "min_tier": "candidate"}),
    );
    assert!(
        nodes(&callees)
            .iter()
            .any(|(id, _, _)| id == "shop/store.py#Storage.save" || id == "shop/store.py#DiskStorage.save")
    );
}

#[test]
fn dependencies_between_files_and_external_modules() {
    let (_t, e) = project();
    let out = ok(&e, "dependencies", json!({"target": "shop"}));
    let deps: Vec<(String, String)> = out
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Dependency {
                target,
                dependency_kind,
                ..
            } => Some((dependency_kind.clone(), target.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(deps, [("external".to_string(), "json".to_string())]);
    let tests = ok(&e, "dependencies", json!({"target": "tests", "transitive": true}));
    let deps: Vec<(String, u32)> = tests
        .results
        .iter()
        .filter_map(|it| match &it.data {
            Data::Dependency { target, depth, .. } => Some((target.clone(), *depth)),
            _ => None,
        })
        .collect();
    // Files first, then external modules at the depth of the file that imports them, plus one.
    assert_eq!(
        deps,
        [
            ("shop/api.py".to_string(), 1),
            ("shop/store.py".to_string(), 2),
            ("json".to_string(), 3)
        ]
    );
    let inbound = ok(
        &e,
        "dependencies",
        json!({"target": "shop/store.py", "direction": "in"}),
    );
    assert!(
        matches!(&inbound.results[0].data, Data::Dependency { target, via, .. }
        if target == "shop/api.py" && via == &vec!["shop/api.py".to_string()])
            || matches!(&inbound.results[0].data, Data::Dependency { target, .. } if target == "shop/api.py")
    );
}

#[test]
fn symbol_reports_use_and_caller_counts() {
    let (_t, e) = project();
    let s = ok(&e, "symbol", json!({"symbol": "shop/api.py#create"}));
    match &s.results[0].data {
        Data::Symbol { uses: Some(u), .. } => {
            assert_eq!((u.references, u.callers), (3, 2), "{u:?}");
        }
        other => panic!("{other:?}"),
    }
    let by_name = ok(&e, "symbol", json!({"name": "Store"}));
    assert!(matches!(&by_name.results[0].data, Data::Symbol { uses: Some(u), .. } if u.references >= 2));
}

#[test]
fn errors_name_the_parameter_and_offer_near_ids() {
    let (_t, e) = project();
    let err = call(&e, "references", json!({"symbol": "shop/api.py#creat"})).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(err.parameter.as_deref(), Some("symbol"));
    assert!(
        err.accepted.contains(&"shop/api.py#create".to_string()),
        "{:?}",
        err.accepted
    );
    let err = call(&e, "graph", json!({"name": "create", "relation": "sideways"})).unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("relation"));
    let err = call(&e, "references", json!({})).unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("symbol"));
}

#[test]
fn pages_of_groups_follow_the_cursor() {
    let (_t, e) = project();
    let first = ok(
        &e,
        "references",
        json!({"symbol": "shop/api.py#create", "limit": 1}),
    );
    assert_eq!(first.results.len(), 1);
    let cursor = first.next_cursor.clone().expect("a second page");
    let second = ok(
        &e,
        "references",
        json!({"symbol": "shop/api.py#create", "limit": 1, "cursor": cursor}),
    );
    assert_eq!(second.results.len(), 1);
    assert_ne!(first.results[0].citation, second.results[0].citation);
    assert!(second.next_cursor.is_none());
}

#[test]
fn a_live_scan_has_no_graph_and_says_so() {
    let (tmp, _e) = project();
    let src = tmp.path().join("src");
    let idx = Index::open(tmp.path().join("other")).unwrap();
    let mut live = engine(idx, &src, "t");
    live.live_only = true;
    let err = call(&live, "references", json!({"symbol": "shop/api.py#create"})).unwrap_err();
    assert_eq!(err.code, ErrorCode::Unavailable);
    assert!(err.message.contains("cerag index"));
    let s = ok(&live, "symbol", json!({"name": "create"}));
    assert!(
        s.notes.iter().any(|n| n.contains("need the graph")),
        "{:?}",
        s.notes
    );
}

#[test]
fn exact_occurrences_hide_syntactic_targets_until_requested() {
    use cerag_cas::{SegmentKey, SegmentStore};
    use cerag_catalog::{manifest, precise};
    use cerag_link::scip::{Document, Encoding, Index, Occurrence, role};

    let (tmp, e) = project();
    let src = tmp.path().join("src").canonicalize().unwrap();
    let repo = cerag_git::Repo::open(&src).unwrap();
    let reference = &opts("t").ref_name;
    let state = e.index.catalog.resolve("t", reference).unwrap().unwrap();
    let base = e.index.catalog.generation(&state.generation).unwrap().unwrap();
    let files = manifest::files(&e.index.store, &base.root().unwrap())
        .unwrap()
        .into_iter()
        .collect();
    let symbol = "fixture python shop 1 tests/test_create().";
    let name = "tests/test_api.py#test_create";
    let fallback = "shop/api.py#create";
    let source = "shop/api.py#bulk";
    let doc = |path: &str, line, start, end, roles| Document {
        path: path.into(),
        encoding: Encoding::Utf8,
        occurrences: vec![Occurrence {
            line,
            start,
            end_line: line,
            end,
            symbol: symbol.into(),
            roles,
        }],
        ..Document::default()
    };
    let mut use_doc = doc("shop/api.py", 9, 12, 18, 0);
    use_doc.occurrences.push(Occurrence {
        line: 4,
        start: 4,
        end_line: 4,
        end: 5,
        symbol: "local 1".into(),
        roles: role::DEFINITION,
    });
    let raw = Index {
        tool: "fixture 1".into(),
        documents: vec![doc("tests/test_api.py", 3, 4, 15, role::DEFINITION), use_doc],
        ..Index::default()
    };
    let (result, _) = precise::ingest(&repo, &e.index.store, &src, "", &files, raw).unwrap();
    let key = SegmentKey::of_content("bp46 graph tool fixture", b"project");
    e.index.store.put(&key, &result).unwrap();
    precise::publish(
        &e.index.store,
        &e.index.catalog,
        &base,
        reference,
        &[(key, result)].into(),
        &files,
    )
    .unwrap();

    let local = call(&e, "references", json!({"name": "s"})).unwrap_err();
    assert_eq!(local.code, ErrorCode::NotFound);

    let exact_uses = ok(&e, "references", json!({"symbol": name, "min_tier": "exact"}));
    assert!(uses(&exact_uses).iter().any(|u| u.3 == source));
    for show in [false, true] {
        let refs = ok(&e, "references", json!({"symbol": fallback, "show_hidden": show}));
        assert_eq!(uses(&refs).iter().any(|u| u.3 == source), show);
        let graph = ok(
            &e,
            "graph",
            json!({"symbol": source, "relation": "callees", "show_hidden": show}),
        );
        assert!(nodes(&graph).iter().any(|n| n.0 == name));
        assert_eq!(nodes(&graph).iter().any(|n| n.0 == fallback), show);
        let impact = ok(
            &e,
            "impact",
            json!({"symbol": fallback, "depth": 1, "show_hidden": show}),
        );
        assert_eq!(
            impact
                .results
                .iter()
                .any(|r| matches!(&r.data, Data::Impact { id, .. } if id == source)),
            show
        );
    }
}

#[test]
fn syntactic_responses_match_the_pre_precise_output_bytes() {
    let (_tmp, e) = project();
    // BLAKE3 of the serialized responses from f0d4136, with only run identities
    // replaced. The context case includes the rendered pack as well as its envelope.
    let cases = [
        (
            "references",
            json!({"name": "save", "min_tier": "candidate", "group_by": "symbol"}),
            "73a2426027b0025785285f1903ea048ec1874b9f33382f1645fb6aceeb7e616c",
        ),
        (
            "impact",
            json!({"symbol": "shop/api.py#create", "depth": 2}),
            "91e9910a3eec333cba6f0b033ba0cf6c3bf636a436e7ebd46d72d75242d47e63",
        ),
        (
            "graph",
            json!({"symbol": "shop/api.py#create", "relation": "callers"}),
            "a59da28f7076ab78d1e63fcddb334369f43a8855600ddce1a42eca6e7619983d",
        ),
        (
            "context_pack",
            json!({"seeds": ["shop/api.py#create"], "budget_tokens": 2500}),
            "fec8a6976cf19077c91a980969dd49ce2730c553d696f6883c484bb979793c03",
        ),
    ];
    for (tool, args, expected) in cases {
        let result = ok(&e, tool, args.clone());
        let bytes = |result: &Envelope| {
            let mut text = serde_json::to_string(result).unwrap();
            if let Some(pack) = &result.pack {
                text.push_str(&pack.text);
                text = text.replace(&pack.id, "PACK").replace(&pack.snapshot, "SNAPSHOT");
            }
            let commit = result.scope.commit.as_deref().unwrap();
            text.replace(commit, "COMMIT")
                .replace(&commit[..7], "SHORT-COMMIT")
                .replace(result.scope.generation.as_deref().unwrap(), "GENERATION")
        };
        let output = bytes(&result);
        assert_eq!(
            blake3::hash(output.as_bytes()).to_hex().as_str(),
            expected,
            "{tool}"
        );
        if tool != "context_pack" {
            let mut args = args;
            args["show_hidden"] = json!(true);
            assert_eq!(bytes(&ok(&e, tool, args)), output);
        }
    }
}
