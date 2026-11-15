//! `validate` (BP-20): every citation CERAG emits validates; each failure has its own status; the
//! grounding policy and the quote check; citations into the working tree are uncommitted.

mod fixture;

use cerag_tools::envelope::{CitationCheck, Data, Envelope, Item};
use fixture::{call, git, indexed, ok, write};
use serde_json::{Value, json};

fn checks(e: &Envelope) -> Vec<(&Item, &CitationCheck)> {
    e.results
        .iter()
        .filter_map(|i| match &i.data {
            Data::CitationCheck(c) => Some((i, c)),
            _ => None,
        })
        .collect()
}

fn summary(e: &Envelope) -> &Value {
    match &e.results[0].data {
        Data::Status { status } => status,
        d => panic!("first result is the verdict: {d:?}"),
    }
}

/// Every check of a long answer, following cursors.
fn validate_all(e: &cerag_tools::Engine, args: Value) -> (Value, Vec<CitationCheck>) {
    let mut args = args;
    args["max_tokens"] = json!(20000);
    args["limit"] = json!(2000);
    let mut out = Vec::new();
    let mut verdict = Value::Null;
    loop {
        let r = ok(e, "validate", args.clone());
        if verdict.is_null() {
            verdict = summary(&r).clone();
        }
        out.extend(checks(&r).into_iter().map(|x| x.1.clone()));
        match r.next_cursor {
            Some(c) => args["cursor"] = json!(c),
            None => break,
        }
    }
    (verdict, out)
}

fn label(e: &cerag_tools::Engine) -> String {
    let r = ok(e, "index_status", json!({}));
    r.scope.commit.unwrap()[..7].to_string()
}

/// Citations a result emits: each item's (except CERAG's status items), the elided regions and
/// near-duplicates of context items, and the uses of references.
fn emitted(e: &Envelope, out: &mut Vec<String>) {
    for it in e.results.iter().chain(&e.near) {
        match &it.data {
            Data::Status { .. } => continue,
            Data::Context(c) => {
                for line in c.text.lines() {
                    if let Some((_, cite)) = line.split_once(" lines elided: ") {
                        out.push(cite.to_string());
                    }
                }
                out.extend(c.similar.iter().cloned());
            }
            _ => {}
        }
        out.push(it.citation.clone());
    }
}

#[test]
fn every_citation_cerag_emits_validates() {
    let f = indexed();
    let calls = [
        ("repo_map", json!({})),
        ("tree", json!({"depth": 4})),
        ("search", json!({"query": "handle_request"})),
        ("search", json!({"query": "where is the configuration parsed"})),
        ("search", json!({"query": "INSTRUCTIONS", "mode": "path"})),
        ("search", json!({"query": "hidden", "mode": "literal"})),
        ("outline", json!({"path": "src/server.py"})),
        ("outline", json!({"path": "src"})),
        ("open", json!({"target": "README.md"})),
        ("open", json!({"target": "src/server.py#route"})),
        ("open", json!({"target": "data/big.txt", "max_tokens": 600})),
        ("symbol", json!({"name": "Config"})),
        ("references", json!({"symbol": "src/server.py#route"})),
        (
            "graph",
            json!({"symbol": "src/server.py#HttpServer.handle_request", "relation": "callees"}),
        ),
        (
            "dependencies",
            json!({"target": "src/server.py", "direction": "in"}),
        ),
        ("tests", json!({"symbol": "src/server.py#route"})),
        ("impact", json!({"symbol": "src/server.py#route"})),
        ("history", json!({"target": "src/config.rs", "mode": "blame"})),
        ("history", json!({"target": "src/server.py"})),
        ("history", json!({"target": "src/server.py", "mode": "diff"})),
        (
            "context_pack",
            json!({"seeds": ["src/server.py#HttpServer.handle_request"], "task_class": "T3", "budget_tokens": 6000}),
        ),
        (
            "context_pack",
            json!({"task": "where is the configuration parsed", "budget_tokens": 1200, "manifest": true}),
        ),
    ];
    let mut cites = Vec::new();
    for (tool, args) in calls {
        let r = ok(&f.engine, tool, args);
        emitted(&r, &mut cites);
    }
    cites.sort();
    cites.dedup();
    assert!(cites.len() >= 30, "{} citations", cites.len());
    // Each on its own line, backticked: paths may hold spaces and markers.
    let text: String = cites.iter().map(|c| format!("- `{c}`\n")).collect();
    let (verdict, results) = validate_all(&f.engine, json!({"text": text, "task_class": "T1"}));
    assert_eq!(results.len(), cites.len(), "{verdict}");
    let bad: Vec<(&str, &str, &str)> = results
        .iter()
        .filter(|c| c.status != "valid")
        .map(|c| (c.written.as_str(), c.status.as_str(), c.message.as_str()))
        .collect();
    assert!(
        bad.is_empty(),
        "{} of {} emitted citations fail: {bad:#?}",
        bad.len(),
        cites.len()
    );
    assert_eq!(verdict["valid"], json!(cites.len()));
    eprintln!("{} emitted citations validate", cites.len());
}

#[test]
fn each_failure_has_its_status() {
    let f = indexed();
    let l = label(&f.engine);
    let head = git(&f.src, &["rev-parse", "HEAD"]).trim().to_string();
    let blob = git(&f.src, &["rev-parse", "HEAD:src/server.py"])
        .trim()
        .to_string();
    let lines = std::fs::read_to_string(f.src.join("src/server.py"))
        .unwrap()
        .lines()
        .count();
    let text = format!(
        "Valid: src/server.py:1-3@{l} and the whole file src/server.py@{l}.\n\
         Unknown commit: src/server.py:1@deadbee.\n\
         Unknown path: src/nope.py:1@{l}.\n\
         Out of range: src/server.py:1-{}@{l}.\n\
         Another repository: cerag://github.com/other/repo@{l}/src/server.py#L1.\n\
         A URI here: cerag://t@{l}/src/server.py#L1-L2.\n\
         ```json\n\
         [{{\"path\": \"src/server.py\", \"commit\": \"{head}\", \"blob\": \"{blob}\", \"start_line\": 1, \"end_line\": 2}},\n\
          {{\"path\": \"src/server.py\", \"commit\": \"{head}\", \"blob\": \"0000000\", \"start_line\": 1}},\n\
          {{\"path\": \"src/server.py\", \"commit\": \"{head}\", \"start_line\": 1, \"end_line\": 1, \"start_byte\": 0, \"end_byte\": 400}}]\n\
         ```\n\
         Uncommitted: src/server.py:1@worktree. Implicit: src/server.py:2-3.\n",
        lines + 5
    );
    let r = ok(&f.engine, "validate", json!({"text": text, "task_class": "T1"}));
    let got: Vec<(String, String)> = checks(&r)
        .iter()
        .map(|(_, c)| (c.form.clone(), c.status.clone()))
        .collect();
    let want: Vec<(&str, &str)> = vec![
        ("compact", "valid"),
        ("compact", "valid"),
        ("compact", "unknown_commit"),
        ("compact", "unknown_path"),
        ("compact", "out_of_range"),
        ("uri", "unknown_repo"),
        ("uri", "valid"),
        ("structured", "valid"),
        ("structured", "blob_mismatch"),
        ("structured", "byte_mismatch"),
        ("compact", "no_overlay"),
        ("compact", "valid"),
    ];
    assert_eq!(
        got.iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect::<Vec<_>>(),
        want,
        "{}",
        cerag_tools::render::envelope(&r)
    );
    let cs = checks(&r);
    // A valid citation carries its full commit, blob, line count and URI form.
    let first = cs[0].1;
    assert_eq!(
        (first.commit.as_str(), first.blob.as_deref()),
        (head.as_str(), Some(blob.as_str()))
    );
    assert_eq!(first.file_lines, Some(lines as u32));
    assert!(first.current && !first.uncommitted);
    assert_eq!(
        first.uri.as_deref(),
        Some(format!("cerag://t@{head}/src/server.py#L1-L3").as_str())
    );
    assert!(cs[4].1.message.contains(&format!("the file has {lines} lines")));
    let implicit = cs[11].1;
    assert!(implicit.implicit && implicit.current);
    // Answer lines are reported.
    assert_eq!(cs[2].1.answer_line, 2);
    let v = summary(&r);
    assert_eq!((v["valid"].as_u64(), v["invalid"].as_u64()), (Some(5), Some(7)));
    assert!(v["grounded"].is_null(), "T1 has no verdict");
}

#[test]
fn the_grounding_policy_lists_failures_and_quotes_are_checked() {
    let f = indexed();
    let l = label(&f.engine);
    let route = std::fs::read_to_string(f.src.join("src/server.py")).unwrap();
    let start = route.lines().position(|x| x.starts_with("def route")).unwrap() + 1;
    let good = format!(
        "`route` returns the request it is given (src/server.py:{start}-{}@{l}):\n\n\
         ```python\ndef route(req):\n    ...\n    return req\n```\n\n\
         - `HttpServer.handle_request` delegates to it (src/server.py:4-6@{l}).\n",
        start + 2
    );
    let r = ok(&f.engine, "validate", json!({"text": good, "task_class": "T2"}));
    let v = summary(&r);
    assert_eq!(v["grounded"], json!(true), "{v}");
    assert_eq!(v["quotes"]["matches"], json!(1));
    assert_eq!(checks(&r)[0].1.quotes, ["matches"]);
    // A changed quote, an uncited finding, and an invented line range.
    let bad = format!(
        "`route` returns the request (src/server.py:{start}-{}@{l}):\n\n\
         ```python\ndef route(req):\n    return req.upper()\n```\n\n\
         - `HttpServer.handle_request` also logs every call.\n\
         - Configuration is parsed in src/config.rs:900-950@{l}.\n",
        start + 2
    );
    let r = ok(&f.engine, "validate", json!({"text": bad, "task_class": "T3"}));
    let v = summary(&r);
    assert_eq!(v["grounded"], json!(false));
    let reasons: Vec<&str> = v["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap())
        .collect();
    assert!(
        reasons
            .iter()
            .any(|x| x.contains("1 of 2 citations do not validate")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|x| x.contains("have no citation")),
        "{reasons:?}"
    );
    assert!(
        reasons.iter().any(|x| x.contains("quotes do not match")),
        "{reasons:?}"
    );
    let uncited: Vec<&Item> = r
        .results
        .iter()
        .filter(|i| matches!(i.data, Data::UncitedClaim(_)))
        .collect();
    assert_eq!(uncited.len(), 1);
    assert_eq!(uncited[0].trust.code(), "X", "answer text is the caller's");
    let Data::UncitedClaim(u) = &uncited[0].data else {
        unreachable!()
    };
    assert!(u.excerpt.contains("also logs every call"));
    assert_eq!(u.answer_line, 8);
    // No citations at all.
    let r = ok(
        &f.engine,
        "validate",
        json!({"text": "The server routes requests.", "task_class": "T2"}),
    );
    assert_eq!(summary(&r)["grounded"], json!(false));
    assert!(r.notes.iter().any(|n| n.contains("no citations were found")));
}

#[test]
fn citations_into_the_working_tree_are_uncommitted() {
    let f = indexed();
    write(
        &f.src,
        "src/new_module.py",
        "def fresh():\n    return 1\n\n\ndef other():\n    return 2\n",
    );
    let repo = cerag_git::Repo::open(&f.src).unwrap();
    cerag_catalog::update_overlay(
        &repo,
        &f.engine.index.store,
        &f.engine.index.catalog,
        &cerag_catalog::OverlayOptions {
            repo_name: "t".into(),
            workspace: "default".into(),
            isolation: Default::default(),
        },
    )
    .unwrap();
    // CERAG's own citations in the overlay scope say `worktree` and validate.
    let s = ok(&f.engine, "search", json!({"query": "fresh"}));
    let cite = s
        .results
        .iter()
        .map(|i| i.citation.clone())
        .find(|c| c.starts_with("src/new_module.py"))
        .expect("overlay result");
    assert!(cite.ends_with("@worktree"), "{cite}");
    let r = ok(
        &f.engine,
        "validate",
        json!({"text": format!("See `{cite}` and src/new_module.py:5-6@worktree, not src/new_module.py:9@worktree.")}),
    );
    let cs = checks(&r);
    assert_eq!(
        cs.iter().map(|(_, c)| c.status.as_str()).collect::<Vec<_>>(),
        ["valid", "valid", "out_of_range"]
    );
    for (it, c) in &cs[..2] {
        assert!(c.uncommitted && c.uri.is_none() && c.commit.is_empty(), "{c:?}");
        assert!(
            it.citation.ends_with("@worktree"),
            "never rendered as a commit citation: {}",
            it.citation
        );
    }
    // A file that is only in the working tree is not at any commit.
    let head = label(&f.engine);
    let r = ok(
        &f.engine,
        "validate",
        json!({"text": format!("src/new_module.py:1@{head}")}),
    );
    assert_eq!(checks(&r)[0].1.status, "unknown_path");
}

#[test]
fn bad_arguments_are_actionable() {
    let f = indexed();
    let e = call(&f.engine, "validate", json!({"text": "x", "task_class": "T9"})).unwrap_err();
    assert_eq!(e.parameter.as_deref(), Some("task_class"));
    let e = call(&f.engine, "validate", json!({})).unwrap_err();
    assert_eq!(e.parameter.as_deref(), Some("text"));
    let big = "a".repeat(cerag_tools_max());
    let e = call(&f.engine, "validate", json!({"text": big})).unwrap_err();
    assert!(e.message.contains("longer than 524288 bytes"), "{}", e.message);
    // Answers well over the default string cap are accepted.
    let long = format!("{}\nsrc/server.py:1@{}", "word ".repeat(4_000), label(&f.engine));
    let r = ok(&f.engine, "validate", json!({"text": long}));
    assert_eq!(checks(&r)[0].1.status, "valid");
}

fn cerag_tools_max() -> usize {
    512 * 1024 + 1
}
