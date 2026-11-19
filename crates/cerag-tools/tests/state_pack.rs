//! Compaction to cited state (CTX-071, BP-34): `context_pack` with `state` rechecks each citation and
//! flags the ones whose file changed since it was read.

mod fixture;

use cerag_tools::envelope::Data;
use fixture::{git, indexed, ok, opts};
use serde_json::{Value, json};

fn status(d: &Data) -> Value {
    match d {
        Data::Status { status } => status.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_state_pack_rechecks_citations_and_flags_changed_files() {
    let fx = indexed();
    let e = &fx.engine;
    let found = ok(e, "search", json!({"query": "HttpServer"}));
    let cite = found.results[0].citation.clone();
    assert!(cite.starts_with("src/server.py"), "{cite}");
    let state = json!({"state": {
        "established": [
            {"claim": "HttpServer handles requests", "citations": [cite.clone()]},
            {"claim": "made up", "citations": ["src/nowhere.py:1-2@abcdef1"]},
        ],
        "decisions": ["keep the handler"],
        "questions": ["who calls route?"],
        "touched": ["src/server.py"],
    }});
    let r = ok(e, "context_pack", state.clone());
    let session = status(&r.results[0].data);
    assert_eq!(session["claims"], 2);
    assert_eq!(session["changed"], 0);
    assert_eq!(session["invalid"], 1);
    assert_eq!(session["questions"][0], "who calls route?");
    let first = status(&r.results[1].data);
    assert_eq!(first["citations"][0]["status"], "valid");
    assert_eq!(first["citations"][0]["changed"], false);
    // The cited file changes in a new commit: the same citation is now flagged.
    let text = std::fs::read_to_string(fx.src.join("src/server.py")).unwrap();
    std::fs::write(fx.src.join("src/server.py"), format!("# changed\n{text}")).unwrap();
    git(&fx.src, &["commit", "-qam", "change the server"]);
    let repo = cerag_git::Repo::open(&fx.src).unwrap();
    cerag_catalog::ingest(&repo, &e.index.store, &e.index.catalog, &opts("t")).unwrap();
    let r = ok(e, "context_pack", state);
    let session = status(&r.results[0].data);
    assert_eq!(session["changed"], 1, "{session}");
    let first = status(&r.results[1].data);
    assert_eq!(first["citations"][0]["changed"], true, "{first}");
    assert!(
        r.notes.iter().any(|n| n.contains("changed since they were read")),
        "{:?}",
        r.notes
    );
    // Claims are the session's text, not repository content checked by CERAG.
    assert_eq!(serde_json::to_value(r.results[1].trust).unwrap(), "X");
}
