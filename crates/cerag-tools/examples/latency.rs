//! Warm, in-process latency of each tool against an indexed repository (NFR-001).
//!
//! ```text
//! cargo run --release -p cerag-tools --example latency -- REPO_DIR [INDEX_DIR] [RUNS] [TOOL]
//! ```
//!
//! `INDEX_DIR` defaults to `$CERAG_HOME/index`; `TOOL` runs only that tool's cases. The repository must have been indexed with `cerag index`.

use cerag_tools::cursor::CursorKey;
use cerag_tools::{CallContext, Engine, Profile, RepoTarget};
use serde_json::{Value, json};
use std::time::Instant;

/// A benchmark case: tool, label, and the arguments of the i-th call.
type Case<'a> = (&'static str, &'static str, Box<dyn Fn(usize) -> Value + 'a>);

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo = args.first().expect("REPO_DIR");
    let index = args.get(1).cloned().unwrap_or_else(|| {
        let home = std::env::var("CERAG_HOME")
            .unwrap_or_else(|_| format!("{}/.cerag", std::env::var("HOME").unwrap()));
        format!("{home}/index")
    });
    let runs: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(50);
    let only = args.get(3).cloned();
    let idx = cerag_catalog::Index::open(&index).unwrap();
    let engine = Engine::new(
        idx,
        CursorKey::from_bytes([0; 32]),
        vec![RepoTarget::local(repo).unwrap()],
    );
    let ctx = CallContext::default();

    // Queries drawn from the repository itself: its symbols and files.
    let files = cerag_tools::call(
        &engine,
        Profile::Full,
        "tree",
        &json!({"depth": 6, "max_tokens": 20000}),
        &ctx,
    )
    .unwrap();
    let paths: Vec<String> = files
        .results
        .iter()
        .filter_map(|i| match &i.data {
            cerag_tools::envelope::Data::Entry {
                path,
                entry,
                language,
                ..
            } if entry == "file" && language.is_some() => Some(path.clone()),
            _ => None,
        })
        .collect();
    let mut names = Vec::new();
    for p in paths.iter().take(40) {
        if let Ok(o) = cerag_tools::call(&engine, Profile::Full, "outline", &json!({"path": p}), &ctx) {
            for i in o.results.iter().take(3) {
                if let cerag_tools::envelope::Data::Symbol { name, .. } = &i.data {
                    names.push(name.clone());
                }
            }
        }
    }
    assert!(!names.is_empty() && !paths.is_empty(), "nothing indexed");
    let pick = |v: &Vec<String>, i: usize| v[i % v.len()].clone();
    let cases: Vec<Case<'_>> = vec![
        (
            "search",
            "identifier (auto)",
            Box::new(|i| json!({"query": pick(&names, i)})),
        ),
        (
            "search",
            "symbol",
            Box::new(|i| json!({"query": pick(&names, i), "mode": "symbol"})),
        ),
        (
            "search",
            "literal",
            Box::new(|i| json!({"query": pick(&names, i), "mode": "literal"})),
        ),
        (
            "search",
            "regex",
            Box::new(|i| json!({"query": format!("fn {}\\b", pick(&names, i)), "mode": "regex"})),
        ),
        (
            "search",
            "ranked",
            Box::new(|i| json!({"query": format!("{} index", pick(&names, i)), "mode": "ranked"})),
        ),
        ("open", "file", Box::new(|i| json!({"target": pick(&paths, i)}))),
        ("outline", "file", Box::new(|i| json!({"path": pick(&paths, i)}))),
        ("symbol", "name", Box::new(|i| json!({"name": pick(&names, i)}))),
        (
            "history",
            "log",
            Box::new(|i| json!({"target": pick(&paths, i), "limit": 20})),
        ),
        (
            "history",
            "blame",
            Box::new(|i| json!({"target": format!("{}:1-40", pick(&paths, i)), "mode": "blame"})),
        ),
        (
            "repo_map",
            "8000 tokens",
            Box::new(|_| json!({"budget_tokens": 8000})),
        ),
        (
            "repo_map",
            "8000, focus",
            Box::new(|i| {
                let p = pick(&paths, i);
                let dir = p.rfind('/').map(|j| p[..j].to_string()).unwrap_or_default();
                json!({"budget_tokens": 8000, "focus": dir})
            }),
        ),
    ];
    println!(
        "{} files, {} names, {runs} runs per case",
        paths.len(),
        names.len()
    );
    println!("{:<10} {:<18} {:>9} {:>9}", "tool", "case", "p50 ms", "p95 ms");
    for (tool, case, args) in &cases {
        if only.as_deref().is_some_and(|o| o != *tool) {
            continue;
        }
        let mut t = Vec::new();
        for i in 0..runs {
            let a = args(i);
            let s = Instant::now();
            let _ = cerag_tools::call(&engine, Profile::Full, tool, &a, &ctx);
            t.push(s.elapsed().as_secs_f64() * 1000.0);
        }
        println!(
            "{tool:<10} {case:<18} {:>9.1} {:>9.1}",
            pct(&mut t.clone(), 0.5),
            pct(&mut t, 0.95)
        );
    }
}
