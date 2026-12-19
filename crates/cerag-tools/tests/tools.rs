//! Behaviour of each read tool against an indexed repository.

mod fixture;

use cerag_tools::envelope::{Data, ErrorCode, Freshness, QueryClass, ServedBy};
use fixture::*;
use serde_json::json;

fn paths(e: &cerag_tools::Envelope) -> Vec<String> {
    e.results.iter().map(|i| i.citation.clone()).collect()
}

#[test]
fn search_routes_and_finds() {
    let f = indexed();
    let e = &f.engine;
    let r = ok(e, "search", json!({"query": "handle_request"}));
    let route = r.route.as_ref().unwrap();
    assert_eq!(route.class, QueryClass::Identifier);
    assert_eq!(route.paths, ["symbol", "literal"]);
    assert!(
        r.results[0].citation.starts_with("src/server.py:4-"),
        "{:?}",
        paths(&r)
    );
    assert!(
        r.results[0].id.as_deref() == Some("src/server.py#HttpServer.handle_request"),
        "{:?}",
        r.results[0]
    );
    assert_eq!(r.scope.served_by, ServedBy::Generation);
    assert_eq!(r.scope.freshness, Freshness::Fresh);

    let r = ok(
        e,
        "search",
        json!({"query": "handle_request", "exclude": ["test"]}),
    );
    assert!(paths(&r).iter().all(|p| !p.starts_with("tests/")));

    let r = ok(e, "search", json!({"query": "src/config.rs"}));
    assert_eq!(r.route.as_ref().unwrap().class, QueryClass::Path);
    assert_eq!(
        paths(&r)[0],
        format!("src/config.rs@{}", &r.scope.commit.as_ref().unwrap()[..7])
    );

    let r = ok(e, "search", json!({"query": "failed to open %s: %s"}));
    assert_eq!(r.route.as_ref().unwrap().paths, ["regex"]);
    assert!(paths(&r)[0].starts_with("src/main.rs:"), "{:?}", paths(&r));

    let r = ok(
        e,
        "search",
        json!({"query": "Traceback: File \"src/server.py\", line 6, in handle_request"}),
    );
    assert!(paths(&r)[0].starts_with("src/server.py:3-9"), "{:?}", paths(&r));

    let r = ok(e, "search", json!({"query": "fn \\w+_config", "mode": "regex"}));
    assert!(r.route.as_ref().unwrap().overridden);
    assert!(paths(&r)[0].starts_with("src/config.rs:"));

    let r = ok(
        e,
        "search",
        json!({"query": "parse configuration", "mode": "semantic"}),
    );
    // The fixture has no vector layer: dense retrieval says so instead of guessing.
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("dense retrieval did not run: the dense index is not built")),
        "{:?}",
        r.notes
    );

    let err = call(e, "search", json!({"query": "fn (", "mode": "regex"})).unwrap_err();
    assert_eq!(
        (err.code, err.parameter.as_deref()),
        (ErrorCode::InvalidParams, Some("query"))
    );
}

#[test]
fn empty_results_carry_near_misses_and_one_suggestion() {
    let f = indexed();
    let e = &f.engine;
    let r = ok(e, "search", json!({"query": "HANDLE_REQUEST", "mode": "literal"}));
    assert!(r.results.is_empty());
    assert!(!r.near.is_empty(), "case-insensitive near misses");
    assert!(r.notes.iter().any(|n| n.contains("ignore_case")), "{:?}", r.notes);

    let r = ok(
        e,
        "search",
        json!({"query": "handle_request", "paths": ["nothing/**"]}),
    );
    assert!(r.results.is_empty() && !r.near.is_empty());
    assert!(
        r.notes.iter().any(|n| n.contains("relax `paths`")),
        "{:?}",
        r.notes
    );

    let r = ok(e, "search", json!({"query": "zzqqxx_nothing_matches"}));
    assert!(r.results.is_empty());
    assert!(
        r.notes.iter().any(|n| n.contains("index_status")),
        "{:?}",
        r.notes
    );
}

#[test]
fn open_reads_targets_and_pages_by_lines() {
    let f = indexed();
    let e = &f.engine;
    let r = ok(e, "open", json!({"target": "src/server.py:4-6"}));
    let Data::Snippet {
        start_line,
        end_line,
        text,
        ..
    } = &r.results[0].data
    else {
        panic!()
    };
    assert_eq!((*start_line, *end_line), (4, 6));
    assert!(text.starts_with("    def handle_request"));
    // TOOL-068: with `anchors`, each line carries LINE#HASH| over its exact content.
    let anchored = ok(e, "open", json!({"target": "src/server.py:4-6", "anchors": true}));
    let Data::Snippet { text: at, .. } = &anchored.results[0].data else {
        panic!()
    };
    let first = at.lines().next().unwrap();
    let (anchor, content) = first.split_once('|').unwrap();
    assert_eq!(anchor, format!("4#{}", cerag_core::anchor::hash(content)));
    assert_eq!(content, text.lines().next().unwrap());

    // A symbol id from search.
    let r = ok(
        e,
        "open",
        json!({"target": "src/server.py#HttpServer.handle_request"}),
    );
    let Data::Snippet {
        start_line, end_line, ..
    } = &r.results[0].data
    else {
        panic!()
    };
    assert_eq!((*start_line, *end_line), (4, 6));
    // A citation, verbatim.
    let cite = r.results[0].citation.clone();
    let again = ok(e, "open", json!({"target": cite}));
    assert_eq!(again.results[0].data, r.results[0].data);

    // A long file in pages, each within the cap; the pages join to the whole file.
    let mut lines = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut args = json!({"target": "data/big.txt", "max_tokens": 2000});
        if let Some(c) = &cursor {
            args["cursor"] = json!(c);
        }
        let r = ok(e, "open", args);
        assert!(r.tokens <= 2000, "{} tokens", r.tokens);
        let Data::Snippet { text, start_line, .. } = &r.results[0].data else {
            panic!()
        };
        assert_eq!(*start_line as usize, lines.len() + 1);
        lines.extend(text.split('\n').map(String::from));
        pages += 1;
        match r.next_cursor {
            Some(c) => {
                assert!(r.omitted > 0);
                cursor = Some(c)
            }
            None => break,
        }
    }
    assert!(pages > 3);
    assert_eq!(lines.len(), 3000);
    assert_eq!(lines[2999], "line number 3000 of the big file");

    // Elision of a long range.
    let r = ok(e, "open", json!({"target": "data/big.txt:1-100", "elide": true}));
    let Data::Snippet { elided, .. } = &r.results[0].data else {
        panic!()
    };
    assert_eq!((elided[0].start_line, elided[0].end_line), (11, 95));

    // Withheld content says why.
    let r = ok(e, "open", json!({"target": ".env"}));
    assert!(matches!(&r.results[0].data, Data::Withheld { reason, .. } if reason.contains("sensitive")));

    // Unknown paths return the closest ones.
    let err = call(e, "open", json!({"target": "src/sever.py"})).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    assert!(
        err.near.iter().any(|i| i.citation.starts_with("src/server.py")),
        "{err:?}"
    );
    let err = call(
        e,
        "open",
        json!({"target": "src/server.py#HttpServer.handle_requst"}),
    )
    .unwrap_err();
    assert!(
        err.near
            .iter()
            .any(|i| i.id.as_deref() == Some("src/server.py#HttpServer.handle_request"))
    );
}

#[test]
fn cursors_are_bound_and_signed() {
    let f = indexed();
    let e = &f.engine;
    let r = ok(e, "open", json!({"target": "data/big.txt", "max_tokens": 500}));
    let c = r.next_cursor.unwrap();
    let err = call(
        e,
        "open",
        json!({"target": "src/server.py", "max_tokens": 500, "cursor": c}),
    )
    .unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("cursor"));
    assert!(err.message.contains("other arguments"));
    // Change the last character, whatever it is (the key is random, so it may already be `0`).
    let last = if c.ends_with('0') { '1' } else { '0' };
    let forged = format!("{}{last}", &c[..c.len() - 1]);
    assert_ne!(forged, c);
    let err = call(e, "open", json!({"target": "data/big.txt", "cursor": forged})).unwrap_err();
    assert!(err.message.contains("not valid"));
    // max_tokens may change between pages.
    assert!(
        call(
            e,
            "open",
            json!({"target": "data/big.txt", "max_tokens": 900, "cursor": c})
        )
        .is_ok()
    );
}

#[test]
fn tree_outline_symbol_history_repo_map_status() {
    let f = indexed();
    let e = &f.engine;
    let r = ok(e, "tree", json!({}));
    let top: Vec<String> = r
        .results
        .iter()
        .map(|i| match &i.data {
            Data::Entry { path, entry, .. } => format!("{entry} {path}"),
            _ => panic!(),
        })
        .collect();
    assert!(
        top.contains(&"dir src".to_string()) && top.contains(&"file README.md".to_string()),
        "{top:?}"
    );
    let r = ok(e, "tree", json!({"path": "src", "include_classes": ["source"]}));
    assert!(r.results.iter().all(|i| i.citation.starts_with("src/")));
    let err = call(e, "tree", json!({"include_classes": ["nonsense"]})).unwrap_err();
    assert!(err.accepted.contains(&"test".to_string()));

    let r = ok(e, "outline", json!({"path": "src/config.rs"}));
    let names: Vec<String> = r
        .results
        .iter()
        .map(|i| match &i.data {
            Data::Symbol {
                qualified,
                symbol_kind,
                ..
            } => format!("{symbol_kind} {qualified}"),
            _ => panic!(),
        })
        .collect();
    assert!(names.contains(&"function parse_config".to_string()), "{names:?}");
    let r = ok(e, "outline", json!({"path": "src", "kinds": ["class"]}));
    assert_eq!(r.results.len(), 1);
    let r = ok(e, "outline", json!({"path": "data/big.txt"}));
    assert!(r.notes.iter().any(|n| n.contains("unavailable")));

    let r = ok(e, "symbol", json!({"name": "parse_config"}));
    let Data::Symbol { doc, signature, .. } = &r.results[0].data else {
        panic!()
    };
    assert_eq!(doc.as_deref(), Some("Parses the configuration."));
    assert!(signature.starts_with("pub fn parse_config"));
    let id = r.results[0].id.clone().unwrap();
    let again = ok(e, "symbol", json!({"symbol": id}));
    assert_eq!(again.results[0].citation, r.results[0].citation);
    // With the graph (BP-15): use and caller counts instead of a note.
    assert!(matches!(
        &again.results[0].data,
        Data::Symbol { uses: Some(_), .. }
    ));
    assert!(!again.notes.iter().any(|n| n.contains("need the graph")));
    let err = call(e, "symbol", json!({})).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);

    let r = ok(e, "history", json!({"target": "src/server.py"}));
    let Data::Commit { subject, author, .. } = &r.results[0].data else {
        panic!()
    };
    assert_eq!((subject.as_str(), author.as_str()), ("first commit", "Ada"));
    assert_eq!(r.results[0].trust.code(), "X");
    let r = ok(
        e,
        "history",
        json!({"target": "src/server.py:1-3", "mode": "blame"}),
    );
    let Data::Blame {
        start_line, end_line, ..
    } = &r.results[0].data
    else {
        panic!()
    };
    assert_eq!((*start_line, *end_line), (1, 3));

    let r = ok(e, "repo_map", json!({"budget_tokens": 1500}));
    assert!(r.tokens <= 1500, "{}", r.tokens);
    assert!(
        r.results
            .iter()
            .any(|i| matches!(&i.data, Data::Project { ecosystem, .. } if ecosystem == "cargo"))
    );
    let first_file = r.results.iter().find_map(|i| match &i.data {
        Data::MapFile { path, role, .. } => Some((path.clone(), role.clone())),
        _ => None,
    });
    assert_eq!(first_file.unwrap().1, "entry point");

    let r = ok(e, "index_status", json!({}));
    let Data::Status { status } = &r.results[0].data else {
        panic!()
    };
    assert!(
        status["languages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|l| l["language"] == "python" && l["tier"] == 1)
    );
    assert_eq!(status["tools"]["version"], cerag_tools::TOOLS_VERSION);
}

#[test]
fn freshness_degradation_and_live_scan() {
    let f = indexed();
    write(&f.src, "src/late.py", "def late_function():\n    pass\n");
    git(&f.src, &["add", "-A"]);
    git(&f.src, &["commit", "-q", "-m", "late"]);
    let mut e = fixture::engine(
        cerag_catalog::Index::open(f.tmp.path().join("idx")).unwrap(),
        &f.src,
        "t",
    );
    e.clock = cerag_tools::Clock::Fixed(cerag_catalog::catalog::now() + 60);
    let r = ok(&e, "search", json!({"query": "parse_config"}));
    assert_eq!(r.scope.lag_commits, Some(1));
    assert_eq!(
        r.scope.freshness,
        Freshness::Fresh,
        "within the lagging threshold"
    );
    e.clock = cerag_tools::Clock::Fixed(cerag_catalog::catalog::now() + 1_000);
    let r = ok(&e, "search", json!({"query": "parse_config"}));
    assert_eq!(r.scope.freshness, Freshness::Stale);
    assert!(
        r.notes
            .iter()
            .any(|n| n.starts_with("warning: the index is stale"))
    );
    let err = call(
        &e,
        "search",
        json!({"query": "parse_config", "require_fresh": true}),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFresh);
    assert!(err.scope.is_some());

    // Nothing indexed: a live scan with the same result shape.
    let empty = cerag_catalog::Index::open(f.tmp.path().join("other")).unwrap();
    let live = fixture::engine(empty, &f.src, "t");
    let r = ok(&live, "search", json!({"query": "late_function"}));
    assert_eq!(r.scope.served_by, ServedBy::LiveScan);
    assert!(
        r.results[0].citation.starts_with("src/late.py:1-2@worktree"),
        "{:?}",
        paths(&r)
    );
    assert!(
        ok(&live, "outline", json!({"path": "src/config.rs"}))
            .results
            .len()
            >= 3
    );
    let r = ok(&live, "open", json!({"target": ".env"}));
    assert!(
        matches!(&r.results[0].data, Data::Withheld { .. }),
        "{:?}",
        r.results[0]
    );
    assert!(
        !ok(&live, "history", json!({"target": "src/late.py"}))
            .results
            .is_empty()
    );

    let err = call(&e, "search", json!({"query": "x", "ref": "refs/heads/nope"})).unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("ref"));
    let err = call(&e, "index_status", json!({"repo": "/somewhere/else"})).unwrap_err();
    assert_eq!(err.accepted, ["t"]);
}

#[test]
fn validation_errors_are_actionable() {
    let f = indexed();
    let e = &f.engine;
    let err = call(e, "search", json!({"query": "x", "mode": "fuzzy"})).unwrap_err();
    assert_eq!(err.parameter.as_deref(), Some("mode"));
    assert!(err.accepted.contains(&"regex".to_string()));
    let err = call(e, "search", json!({"q": "x"})).unwrap_err();
    assert!(err.message.contains("unknown parameter `q`") && err.accepted.contains(&"query".to_string()));
    let err = call(e, "search", json!({"query": "x", "kinds": ["func"]})).unwrap_err();
    assert!(err.accepted.contains(&"function".to_string()));
    let err = call(e, "nope", json!({})).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
    let err = cerag_tools::call(
        e,
        cerag_tools::Profile::Core,
        "index_status",
        &json!({}),
        &Default::default(),
    )
    .unwrap_err();
    assert!(err.message.contains("core profile"));
    assert!(
        call(e, "cerag_search", json!({"query": "x"})).is_ok(),
        "namespaced names are accepted"
    );
}

/// Calls as agents made them in the BP-58 live run, which failed before: a plain directory in `paths`,
/// `.` as the tree root, and the commit a citation shows as `ref`.
#[test]
fn agent_shaped_paths_roots_and_refs_are_understood() {
    let f = indexed();
    let e = &f.engine;
    for dir in ["tests", "tests/", "./tests"] {
        let r = ok(e, "search", json!({"query": "handle_request", "paths": [dir]}));
        assert!(!r.results.is_empty(), "{dir}: {:?}", r.notes);
        assert!(
            paths(&r).iter().all(|p| p.starts_with("tests/")),
            "{dir}: {:?}",
            paths(&r)
        );
    }
    let r = ok(e, "symbol", json!({"name": "handle_request", "path": "src"}));
    assert!(!r.results.is_empty());

    let root = ok(e, "tree", json!({"path": "."}));
    assert_eq!(paths(&root), paths(&ok(e, "tree", json!({}))));
    assert!(!ok(e, "tree", json!({"path": "./src/"})).results.is_empty());

    let head = ok(e, "search", json!({"query": "handle_request"}));
    let commit = head.scope.commit.clone().unwrap();
    for r in [&commit[..7], commit.as_str(), "main"] {
        let got = ok(e, "search", json!({"query": "handle_request", "ref": r}));
        assert_eq!(got.scope.commit.as_deref(), Some(commit.as_str()), "{r}");
    }
    let err = call(e, "search", json!({"query": "x", "ref": "0000000"})).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidParams);
}
