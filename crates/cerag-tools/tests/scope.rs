//! Read scopes (BP-24, SEC-022, SEC-026): every tool answers only from repositories the caller may
//! read, and an unreadable repository is indistinguishable from one the server does not serve.

mod fixture;

use cerag_authz::{Pseudonymiser, ReadScope};
use cerag_catalog::{Index, ingest};
use cerag_tools::cursor::CursorKey;
use cerag_tools::envelope::Data;
use cerag_tools::{CallContext, Clock, Engine, Profile, RepoTarget};
use fixture::{files, git, opts, write};
use serde_json::{Value, json};
use std::sync::Arc;

const A: &str = "github.com/acme/a";
const B: &str = "github.com/acme/b";

/// One valid call per tool (the full profile).
fn calls() -> Vec<(&'static str, Value)> {
    vec![
        ("repo_map", json!({})),
        ("tree", json!({"depth": 2})),
        ("search", json!({"query": "handle_request"})),
        ("outline", json!({"path": "src/server.py"})),
        ("open", json!({"target": "src/config.rs"})),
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
        ("impact", json!({"symbol": "src/server.py#route"})),
        ("tests", json!({"symbol": "src/server.py#route"})),
        ("history", json!({"target": "src/config.rs", "mode": "blame"})),
        ("index_status", json!({})),
        (
            "context_pack",
            json!({"seeds": ["src/server.py#route"], "budget_tokens": 2000}),
        ),
        (
            "validate",
            json!({"text": "Routing is in src/server.py:9-11 and `route`."}),
        ),
        ("issues", json!({})),
    ]
}

struct Two {
    _tmp: tempfile::TempDir,
    engine: Engine,
}

fn two() -> Two {
    let tmp = tempfile::tempdir().unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let mut targets = Vec::new();
    for name in [A, B] {
        let src = tmp.path().join(name.rsplit('/').next().unwrap());
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        files(&src);
        write(&src, "SECRET_ONLY_IN.md", &format!("only in {name}\n"));
        git(&src, &["add", "-A"]);
        git(&src, &["commit", "-q", "-m", "first"]);
        let repo = cerag_git::Repo::open(&src).unwrap();
        ingest(&repo, &idx.store, &idx.catalog, &opts(name)).unwrap();
        targets.push(RepoTarget {
            root: std::fs::canonicalize(&src).unwrap(),
            name: name.into(),
        });
    }
    let mut engine = Engine::new(idx, CursorKey::from_bytes([42; 32]), targets);
    engine.clock = Clock::Fixed(cerag_catalog::catalog::now() + 60);
    Two { _tmp: tmp, engine }
}

fn call_in(
    e: &Engine,
    scope: &ReadScope,
    repo: Option<&str>,
    tool: &str,
    args: &Value,
) -> Result<cerag_tools::Envelope, cerag_tools::ToolError> {
    let ctx = CallContext {
        scope: scope.clone(),
        repo: repo.map(String::from),
        ..Default::default()
    };
    cerag_tools::call(e, Profile::Full, tool, args, &ctx)
}

fn call(
    e: &Engine,
    scope: &ReadScope,
    tool: &str,
    args: &Value,
) -> Result<cerag_tools::Envelope, cerag_tools::ToolError> {
    call_in(e, scope, None, tool, args)
}

/// Selects `repo` through the connection, and also through the argument where the tool takes one.
fn both_ways(
    e: &Engine,
    scope: &ReadScope,
    repo: &str,
    tool: &str,
    args: &Value,
) -> Vec<Result<cerag_tools::Envelope, cerag_tools::ToolError>> {
    let mut out = vec![call_in(e, scope, Some(repo), tool, args)];
    if matches!(tool, "issues" | "index_status") {
        let mut a = args.clone();
        a["repo"] = json!(repo);
        out.push(call(e, scope, tool, &a));
    }
    out
}

#[test]
fn every_tool_is_covered() {
    let names: Vec<&str> = cerag_tools::tools::definitions(Profile::Full)
        .iter()
        .map(|d| d.name)
        .collect();
    let covered: Vec<&str> = calls().iter().map(|(n, _)| *n).collect();
    for n in names {
        assert!(covered.contains(&n), "no scope test for `{n}`");
    }
}

#[test]
fn unreadable_repositories_look_like_missing_ones() {
    let t = two();
    let only_a = ReadScope::only([A.to_string()]);
    for (tool, args) in calls() {
        // The default is the first readable repository.
        let ok = call(&t.engine, &only_a, tool, &args).unwrap_or_else(|e| panic!("{tool}: {e:?}"));
        assert_eq!(ok.scope.repo, A, "{tool}");
        for named in both_ways(&t.engine, &only_a, A, tool, &args) {
            assert_eq!(named.unwrap().scope.repo, A);
        }
        // B exists but is unreadable: the same error as a repository that does not exist.
        let hidden = both_ways(&t.engine, &only_a, B, tool, &args);
        let missing = both_ways(&t.engine, &only_a, "github.com/acme/none", tool, &args);
        for (h, m) in hidden.into_iter().zip(missing) {
            let (h, m) = (h.unwrap_err(), m.unwrap_err());
            assert_eq!(
                serde_json::to_value(&h).unwrap(),
                serde_json::to_value(&m).unwrap(),
                "{tool}"
            );
            assert_eq!(h.accepted, [A], "{tool}: only readable names are offered");
            let text = serde_json::to_string(&h).unwrap();
            assert!(
                !text.contains(B) && !text.contains("acme/b"),
                "{tool} names the hidden repository"
            );
        }
        // A filesystem path is not a way in either.
        let root = t.engine.repos[1].root.display().to_string();
        for r in both_ways(&t.engine, &only_a, &root, tool, &args) {
            assert_eq!(r.unwrap_err().parameter.as_deref(), Some("repo"), "{tool}");
        }
        // Nothing readable: no repository at all.
        let none = call(&t.engine, &ReadScope::none(), tool, &args).unwrap_err();
        assert!(
            none.message.contains("no repository you can read"),
            "{tool}: {}",
            none.message
        );
        assert!(none.accepted.is_empty());
    }
}

#[test]
fn local_mode_reads_everything_it_serves() {
    let t = two();
    for repo in [A, B] {
        let r = call_in(
            &t.engine,
            &ReadScope::All,
            Some(repo),
            "search",
            &json!({"query": "only in", "mode": "literal"}),
        )
        .unwrap();
        assert_eq!(r.scope.repo, repo);
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains(&format!("only in {repo}")), "{text}");
    }
}

#[test]
fn authors_are_pseudonymised_when_the_tenant_asks() {
    let mut t = two();
    let plain = call(
        &t.engine,
        &ReadScope::All,
        "history",
        &json!({"target": "src/config.rs", "mode": "blame"}),
    )
    .unwrap();
    assert!(serde_json::to_string(&plain).unwrap().contains("Ada"));
    let p = Arc::new(Pseudonymiser::new(b"tenant-secret-0123456789").unwrap());
    let alias = p.author("Ada");
    t.engine.authors = Some(p);
    for args in [json!({"target": "src/config.rs", "mode": "blame"}), json!({})] {
        let r = call(&t.engine, &ReadScope::All, "history", &args).unwrap();
        let text = serde_json::to_string(&r).unwrap();
        assert!(!text.contains("Ada") && !text.contains("ada@t.invalid"), "{text}");
        let authors: Vec<&String> = r
            .results
            .iter()
            .filter_map(|i| match &i.data {
                Data::Commit { author, .. }
                | Data::Blame { author, .. }
                | Data::SymbolChange { author, .. } => Some(author),
                _ => None,
            })
            .collect();
        assert!(!authors.is_empty());
        assert!(authors.iter().all(|a| **a == alias), "{authors:?} vs {alias}");
        let rendered = cerag_tools::render::envelope(&r);
        assert!(!rendered.contains("Ada"), "{rendered}");
    }
}
