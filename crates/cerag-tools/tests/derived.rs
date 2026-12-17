//! Generated retrieval fields in `search` (BP-53): descriptions and file summaries rank code on
//! Concept routes when their layer is on (ING-093, ING-094), never appear in results themselves, and
//! stop contributing as soon as the cited code changes (INC-096).

mod fixture;

use cerag_catalog::{Index, ingest};
use cerag_derived::generate::{Chat, Generator};
use cerag_derived::{Store, corpus, index::Retrieval};
use fixture::{engine, git, ok, opts, write};
use serde_json::{Value, json};
use std::sync::Arc;

/// Describes the retry code in words that appear nowhere in the repository.
struct Scripted;

impl Chat for Scripted {
    fn complete(&mut self, system: &str, prompt: &str) -> Result<String, String> {
        let words = |text: &str| {
            if text.contains("backoff") || text.contains("progressively") {
                "Waits progressively longer after each outage before contacting the remote host anew."
            } else {
                "Formats an invoice total for printing."
            }
        };
        if system.contains("search index") {
            let items: Vec<Value> = prompt
                .split("\n[")
                .enumerate()
                .map(|(i, part)| json!({"id": i + 1, "sentences": [words(part)]}))
                .collect();
            Ok(json!({ "descriptions": items }).to_string())
        } else {
            Ok(json!({"sentences": [{"text": words(prompt), "evidence": [1]}]}).to_string())
        }
    }
}

const RETRY: &str = "def retry_with_backoff(call, attempts=5):\n    delay = 0.1\n    for _ in range(attempts):\n        try:\n            return call()\n        except ConnectionError:\n            sleep(delay)\n            delay *= 2\n";

fn retrieval(src: &std::path::Path, idx: &Index, home: &std::path::Path) -> Arc<Retrieval> {
    let repo = cerag_git::Repo::open(src).unwrap();
    let rec = ingest(&repo, &idx.store, &idx.catalog, &opts("t"))
        .unwrap()
        .generation;
    let corpus = corpus::collect(&repo, &idx.store, &rec).unwrap();
    let store = Store::open(home, "t").unwrap();
    let mut chat = Scripted;
    let mut g = Generator::new(&mut chat, &store, "t", &rec.commit, "scripted");
    let d = g.describe(&corpus.chunks).unwrap();
    g.files(&corpus.chunks, &d).unwrap();
    g.save().unwrap();
    Arc::new(Retrieval::build(&store.load(&corpus.blobs).artefacts))
}

fn paths(env: &cerag_tools::Envelope) -> Vec<String> {
    env.results
        .iter()
        .map(|r| {
            r.citation
                .split(['@', ':'])
                .next()
                .unwrap_or_default()
                .to_string()
        })
        .collect()
}

#[test]
fn generated_fields_rank_code_only_while_it_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "src/net/retry.py", RETRY);
    write(
        &src,
        "src/billing/invoice.py",
        "def total(lines):\n    return sum(l.amount for l in lines)\n",
    );
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "first"]);
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let home = tmp.path().join("home");
    let fields = retrieval(&src, &idx, &home);
    assert!(fields.descriptions.len() >= 2 && fields.summaries.len() >= 2);

    let mut e = engine(idx, &src, "t");
    e.layers.dense = false;
    e.derived.insert("t".into(), fields);
    let query = json!({"query": "what contacts the remote host anew after an outage"});

    // Layer off: the route has no generated field, and nothing matches the question's words.
    let off = ok(&e, "search", query.clone());
    assert!(!off.route.as_ref().unwrap().paths.iter().any(|p| p == "described"));

    // Layer on: the description finds the retry code; results carry code, not generated text.
    e.layers.descriptions = true;
    e.layers.summaries = true;
    let on = ok(&e, "search", query.clone());
    let route = &on.route.as_ref().unwrap().paths;
    assert!(route.iter().any(|p| p == "described") && route.iter().any(|p| p == "summarised"));
    assert_eq!(paths(&on).first().map(String::as_str), Some("src/net/retry.py"));
    let text = serde_json::to_string(&on.results).unwrap();
    assert!(
        !text.contains("progressively longer"),
        "generated text is never served by search"
    );

    // The cited code changes: its descriptions no longer count (INC-096).
    write(
        &src,
        "src/net/retry.py",
        &RETRY.replace("delay *= 2", "delay *= 3"),
    );
    git(&src, &["commit", "-qam", "change the retry"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    ingest(&repo, &e.index.store, &e.index.catalog, &opts("t")).unwrap();
    let stale = ok(&e, "search", query);
    assert!(
        !paths(&stale).iter().any(|p| p == "src/net/retry.py"),
        "{:?}",
        paths(&stale)
    );
}

#[test]
fn an_engine_loads_a_written_layer_only_when_asked() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(&src, "src/net/retry.py", RETRY);
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "first"]);
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let home = tmp.path().join("home");
    retrieval(&src, &idx, &home);
    let mut e = engine(idx, &src, "t");
    assert!(e.derived.is_empty(), "nothing is loaded by default");
    e.notes_home = home.clone();
    e.load_derived();
    assert!(e.derived.get("t").is_some_and(|r| !r.descriptions.is_empty()));
    // A repository without a layer gets nothing, and nothing is created for it.
    e.notes_home = tmp.path().join("empty");
    e.derived.clear();
    e.load_derived();
    assert!(e.derived.is_empty() && !tmp.path().join("empty").exists());
}
