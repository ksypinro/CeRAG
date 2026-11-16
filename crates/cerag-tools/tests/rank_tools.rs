//! Graph ranking in `repo_map` (BP-18): importance, Personalized PageRank from the focus, and budget
//! fitting for every token estimator.

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_tools::Profile;
use cerag_tools::engine::CallContext;
use cerag_tools::envelope::{Data, Envelope};
use cerag_tools::tokens::ModelFamily;
use fixture::{engine, git, ok, opts, write};
use serde_json::{Value, json};
use std::path::Path;

fn build(files: &[(String, String)]) -> (tempfile::TempDir, cerag_tools::Engine) {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    for (p, t) in files {
        write(&src, p, t);
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    let e = engine(idx, Path::new(&src), "t");
    (tmp, e)
}

fn map_files(e: &Envelope) -> Vec<(String, Vec<String>)> {
    e.results
        .iter()
        .filter_map(|it| match &it.data {
            Data::MapFile { path, symbols, .. } => Some((path.clone(), symbols.clone())),
            _ => None,
        })
        .collect()
}

fn pos(m: &[(String, Vec<String>)], p: &str) -> usize {
    m.iter().position(|x| x.0 == p).unwrap_or(usize::MAX)
}

/// A hub used by many modules, and a large file nothing uses.
fn hub_repo() -> Vec<(String, String)> {
    let mut f = vec![
        (
            "app/hub.py".to_string(),
            "def util(x):\n    return x\n\n\ndef rarely(x):\n    return x\n".to_string(),
        ),
        (
            "app/lonely.py".into(),
            (0..12)
                .map(|i| format!("def lonely_{i}():\n    pass\n\n\n"))
                .collect::<String>(),
        ),
    ];
    for i in 0..15 {
        f.push((
            format!("app/m{i}.py"),
            format!("from app.hub import util\n\n\ndef f{i}():\n    return util({i})\n"),
        ));
    }
    f
}

#[test]
fn importance_ranks_the_most_used_file_first() {
    let (_t, e) = build(&hub_repo());
    let m = map_files(&ok(&e, "repo_map", json!({})));
    assert!(pos(&m, "app/hub.py") < pos(&m, "app/lonely.py"), "{m:?}");
    assert_eq!(pos(&m, "app/hub.py"), 0, "{m:?}");
    let r = ok(&e, "repo_map", json!({}));
    assert!(
        r.notes.iter().any(|n| n.starts_with("ranking: importance")),
        "{:?}",
        r.notes
    );
}

fn clusters(flag: Option<bool>) -> Vec<(String, String)> {
    let mut f = vec![
        (
            "lib/money.py".to_string(),
            "def cents(x):\n    return x\n".to_string(),
        ),
        ("lib/text.py".into(), "def tokens(x):\n    return x\n".into()),
    ];
    for i in 0..4 {
        f.push((
            format!("services/billing/b{i}.py"),
            format!("from lib.money import cents\n\n\ndef bill{i}():\n    return cents({i})\n"),
        ));
    }
    // The search cluster is larger, so `text` has the higher global importance.
    for i in 0..8 {
        f.push((
            format!("services/search/s{i}.py"),
            format!("from lib.text import tokens\n\n\ndef find{i}():\n    return tokens({i})\n"),
        ));
    }
    if let Some(v) = flag {
        f.push((
            ".cerag.yaml".into(),
            format!("version: 1\nflags:\n  retrieval.personalized_ranking: {v}\n"),
        ));
    }
    f
}

#[test]
fn personalised_ranking_follows_the_focus() {
    let (_t, e) = build(&clusters(None));
    let global = map_files(&ok(&e, "repo_map", json!({})));
    assert!(
        pos(&global, "lib/text.py") < pos(&global, "lib/money.py"),
        "globally, text is used more: {global:?}"
    );
    let r = ok(&e, "repo_map", json!({"focus": "services/billing"}));
    let m = map_files(&r);
    assert!(
        pos(&m, "lib/money.py") < pos(&m, "lib/text.py"),
        "the focus's dependency comes first: {m:?}"
    );
    assert!(
        pos(&m, "lib/money.py") < pos(&m, "services/search/s0.py"),
        "{m:?}"
    );
    assert!(
        r.notes.iter().any(|n| n.contains("Personalized PageRank")),
        "{:?}",
        r.notes
    );
    // With the flag off, only files under the focus are boosted.
    let (_t2, e2) = build(&clusters(Some(false)));
    let r2 = ok(&e2, "repo_map", json!({"focus": "services/billing"}));
    let m2 = map_files(&r2);
    assert!(pos(&m2, "lib/text.py") < pos(&m2, "lib/money.py"), "{m2:?}");
    assert!(
        r2.notes.iter().any(|n| n.contains("under the focus boosted")),
        "{:?}",
        r2.notes
    );
}

#[test]
fn budget_fitting_is_within_ten_percent_for_every_estimator() {
    // Plenty of content: 300 modules with six documented functions each.
    let mut files = hub_repo();
    for i in 0..300 {
        let body: String = (0..6)
            .map(|j| format!("def function_number_{j}_of_module_{i}(argument_one, argument_two, argument_three):\n    return util(argument_one)\n\n\n"))
            .collect();
        files.push((
            format!("pkg/mod_{i:03}.py"),
            format!("from app.hub import util\n\n\n{body}"),
        ));
    }
    let (_t, e) = build(&files);
    for family in [
        ModelFamily::Generic,
        ModelFamily::Claude,
        ModelFamily::Gpt,
        ModelFamily::Gemini,
    ] {
        for budget in [600u64, 2_000, 8_000] {
            let ctx = CallContext {
                family,
                ..Default::default()
            };
            let args: Value = json!({"budget_tokens": budget});
            let env = cerag_tools::call(&e, Profile::Full, "repo_map", &args, &ctx).unwrap();
            assert!(env.tokens <= budget, "{family:?} {budget}: {} tokens", env.tokens);
            assert!(
                env.tokens * 10 >= budget * 9,
                "{family:?} {budget}: {} tokens is not within 10%",
                env.tokens
            );
            assert!(env.omitted > 0);
            // The reported count matches the envelope.
            let measured = cerag_tools::tokens::estimate(&serde_json::to_string(&env).unwrap(), family);
            assert!(
                measured.abs_diff(env.tokens) <= 2,
                "{family:?} {budget}: {measured} vs {}",
                env.tokens
            );
        }
    }
}
