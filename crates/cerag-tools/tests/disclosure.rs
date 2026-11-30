//! Progressive disclosure (TOOL-062) and goal-aware pruning (TOOL-065), BP-32.

mod fixture;

use cerag_tools::tools::{Profile, definitions};
use cerag_tools::{CallContext, call};
use fixture::{indexed, ok};
use serde_json::{Value, json};

#[test]
fn the_progressive_profile_loads_core_and_finds_the_rest() {
    let core: Vec<&str> = definitions(Profile::Core).iter().map(|d| d.name).collect();
    let prog: Vec<&str> = definitions(Profile::Progressive).iter().map(|d| d.name).collect();
    assert_eq!(prog.len(), core.len() + 1);
    assert!(prog.contains(&"find_tools"));
    assert!(!definitions(Profile::Full).iter().any(|d| d.name == "find_tools"));
    let fx = indexed();
    let ctx = CallContext::default();
    let found = call(
        &fx.engine,
        Profile::Progressive,
        "find_tools",
        &json!({"query": "who calls this function", "detail": "schema"}),
        &ctx,
    )
    .unwrap();
    let first = match &found.results[0].data {
        cerag_tools::envelope::Data::Status { status } => status.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        ["graph", "references"].contains(&first["name"].as_str().unwrap()),
        "{first}"
    );
    assert!(first["input_schema"]["properties"].is_object());
    let mut expected: Vec<_> = definitions(Profile::Full)
        .into_iter()
        .filter(|d| !d.core)
        .map(|d| d.name.to_string())
        .collect();
    expected.push("builds".into());
    for detail in ["name", "description", "schema"] {
        let found = call(
            &fx.engine,
            Profile::Progressive,
            "find_tools",
            &json!({"detail": detail, "limit": 20, "max_tokens": 20000}),
            &ctx,
        )
        .unwrap();
        let entries: Vec<_> = found
            .results
            .iter()
            .map(|r| match &r.data {
                cerag_tools::envelope::Data::Status { status } => status,
                other => panic!("{other:?}"),
            })
            .collect();
        let names: Vec<_> = entries.iter().map(|s| s["name"].as_str().unwrap()).collect();
        assert_eq!(names, expected);
        let builds = entries.last().unwrap();
        assert_eq!(
            builds.as_object().unwrap().len(),
            match detail {
                "name" => 1,
                "description" => 3,
                _ => 4,
            }
        );
        if detail == "schema" {
            assert!(builds["input_schema"]["properties"]["commit"].is_object());
        }
    }
    for (profile, allowed) in [
        (Profile::Progressive, true),
        (Profile::Core, false),
        (Profile::Full, false),
    ] {
        assert_eq!(
            call(&fx.engine, profile, "builds", &json!({"run":"local:ci"}), &ctx).is_ok(),
            allowed
        );
    }
    // A found tool is callable in the progressive profile, not in the core one.
    assert!(call(&fx.engine, Profile::Progressive, "index_status", &json!({}), &ctx).is_ok());
    assert!(call(&fx.engine, Profile::Core, "index_status", &json!({}), &ctx).is_err());
}

/// Discovery on the labelled tool-selection set: for each query whose tool is not in the core profile,
/// where `find_tools` ranks it. Printed for the decision record; the floor guards regressions.
#[test]
fn find_tools_ranks_the_labelled_tool_near_the_top() {
    let set = include_str!("../../../eval/sets/tool-selection.jsonl");
    let hidden = cerag_tools::tools::discoverable();
    let (mut n, mut top1, mut top3) = (0, 0, 0);
    for line in set.lines().filter(|l| !l.trim().is_empty()) {
        let v: Value = serde_json::from_str(line).unwrap();
        let tool = v["tool"].as_str().unwrap();
        if !hidden.iter().any(|d| d.name == tool) {
            continue;
        }
        n += 1;
        let ranked = cerag_tools::tools::find_tools::rank(&hidden, v["query"].as_str().unwrap());
        let pos = ranked.iter().position(|(d, _)| d.name == tool);
        top1 += usize::from(pos == Some(0));
        top3 += usize::from(pos.is_some_and(|p| p < 3));
    }
    eprintln!("find_tools discovery: {top1}/{n} first, {top3}/{n} in the top 3");
    assert!(n >= 10);
    assert!(top3 * 2 >= n, "{top3}/{n} in the top 3");
}

#[test]
fn a_goal_prunes_long_reads_only_when_the_layer_is_on() {
    let mut fx = indexed();
    let long: String = (0..120)
        .map(|i| {
            if i == 70 {
                "def retry_with_backoff(call):\n    sleep(backoff)\n\n".to_string()
            } else {
                format!("def helper_{i}(x):\n    return x + {i}\n\n")
            }
        })
        .collect();
    std::fs::write(fx.src.join("src/long.py"), &long).unwrap();
    fixture::git(&fx.src, &["add", "-A"]);
    fixture::git(&fx.src, &["commit", "-q", "-m", "long"]);
    let repo = cerag_git::Repo::open(&fx.src).unwrap();
    cerag_catalog::ingest(
        &repo,
        &fx.engine.index.store,
        &fx.engine.index.catalog,
        &fixture::opts("t"),
    )
    .unwrap();
    let args =
        json!({"target": "src/long.py", "goal": "retry with exponential backoff", "max_tokens": 20000});
    let r = ok(&fx.engine, "open", args.clone());
    assert!(
        r.notes.iter().any(|n| n.contains("pruning is off")),
        "{:?}",
        r.notes
    );
    fx.engine.layers.pruning = true;
    let r = ok(&fx.engine, "open", args);
    let (text, elided, end) = match &r.results[0].data {
        cerag_tools::envelope::Data::Snippet {
            text,
            elided,
            end_line,
            ..
        } => (text.clone(), elided.clone(), *end_line),
        other => panic!("{other:?}"),
    };
    assert!(text.contains("def retry_with_backoff"), "{text}");
    assert!(!elided.is_empty());
    assert_eq!(end, 360, "the range and its citation are the whole file");
    assert!(r.notes.iter().any(|n| n.starts_with("pruned ")), "{:?}", r.notes);
}
