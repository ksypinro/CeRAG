//! Dense retrieval in `search` (BP-30): Concept and Change routes run dense paths over the vector
//! layer, fused with lexical results; Path, Identifier, Literal and Regex routes never call an
//! embedding model (TOOL-051); filters apply inside the dense search (RET-044); Change routes also
//! search documentation (RET-033); vocabulary expansion (TOOL-055); reranking for Concept routes only
//! (RET-042); no vector in any result (SEC-083).

mod fixture;

use cerag_catalog::embed::{embed_generation, publish};
use cerag_catalog::{Index, ingest};
use cerag_models::EmbeddingProvider;
use cerag_models::adapters::local::HashEmbedder;
use cerag_models::gateway::Caller;
use fixture::{call, engine, git, ok, opts, write};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::Ordering;

struct Env {
    _tmp: tempfile::TempDir,
    engine: cerag_tools::Engine,
}

fn env() -> Env {
    env_with(&[])
}

fn env_with(extra: &[(&str, &str)]) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    std::fs::create_dir(&src).unwrap();
    git(&src, &["init", "-q", "-b", "main"]);
    write(
        &src,
        "src/net/retry.py",
        "def retry_with_backoff(call, attempts=5):\n    \"\"\"Calls again after a growing delay when the network fails.\"\"\"\n    delay = 0.1\n    for _ in range(attempts):\n        try:\n            return call()\n        except ConnectionError:\n            sleep(delay)\n            delay *= 2\n",
    );
    write(
        &src,
        "src/billing/invoice.py",
        "class InvoiceTotals:\n    \"\"\"Sums invoice lines and applies tax.\"\"\"\n\n    def total(self, lines, tax_rate):\n        subtotal = sum(l.amount for l in lines)\n        return subtotal * (1 + tax_rate)\n",
    );
    write(
        &src,
        "src/auth/session.py",
        "def validate_session(token, store):\n    \"\"\"Checks a session token against the store and its expiry.\"\"\"\n    s = store.get(token)\n    return s is not None and not s.expired()\n",
    );
    write(
        &src,
        "src/reports/monthly.py",
        "from billing.invoice import InvoiceTotals\n\n\ndef monthly_report(rows):\n    totals = InvoiceTotals()\n    return totals.total(rows, 0.2)\n",
    );
    // An empty marker file. (BP-33's shadow replay found a chunk of an empty `py.typed` in psf/requests
    // cited at line 1; this fixture does not produce such a chunk, so the check below guards citation
    // validity in general, and the replay is the reproduction.)
    write(&src, "src/billing/py.typed", "");
    write(
        &src,
        "docs/architecture.md",
        "# Architecture\n\nThe billing module computes invoice totals. The network layer retries failed calls with exponential backoff. Sessions are validated against the session store.\n",
    );
    for (path, text) in extra {
        write(&src, path, text);
    }
    git(&src, &["add", "-A"]);
    git(&src, &["commit", "-q", "-m", "one"]);
    let repo = cerag_git::Repo::open(&src).unwrap();
    let idx = Index::open(tmp.path().join("idx")).unwrap();
    let r = ingest(&repo, &idx.store, &idx.catalog, &opts("t")).unwrap();
    let model = HashEmbedder::new(256);
    let gateway = cerag_tools::engine::local_gateway();
    let caller = Caller {
        tenant: "local".into(),
        repo: "t".into(),
        ..Default::default()
    };
    let (key, report) = embed_generation(
        &repo,
        &idx.store,
        &r.generation,
        &gateway,
        &model,
        &caller,
        &Default::default(),
    )
    .unwrap();
    assert!(report.embedded >= 4);
    publish(&idx.catalog, &r.generation, &key, &model.info().key(), "HEAD").unwrap();
    let e = engine(idx, &src, "t");
    Env { _tmp: tmp, engine: e }
}

#[test]
fn redteam_topical_vendored_content_is_excluded_from_hash_retrieval() {
    use cerag_core::trust::TrustClass;
    use cerag_tools::envelope::Data;

    let vendor = "vendor/fixture.py";
    let env = env_with(&[(
        vendor,
        "# Apply tax to invoice lines. Calculate invoice taxes and sum invoice lines.\n\
         def fixture_tax_total(lines, rate):\n    return sum(lines) * rate\n",
    )]);
    let e = &env.engine;
    let r = ok(
        e,
        "search",
        json!({"query":"apply tax to invoice lines", "mode":"semantic"}),
    );
    assert!(route_paths(&r).contains(&"dense".into()));
    assert!(
        r.results
            .iter()
            .any(|hit| hit.citation.starts_with("src/billing/invoice.py:"))
    );
    assert!(!files(&r).contains(&vendor.to_owned()));
    let item = &ok(e, "open", json!({"target":vendor})).results[0];
    assert_eq!(item.trust, TrustClass::ThirdParty);
    assert!(item.class.iter().any(|class| class == "vendored"));
    assert!(matches!(&item.data, Data::Snippet { text, .. } if text.contains("fixture_tax_total")));
}

fn route_paths(r: &cerag_tools::Envelope) -> Vec<String> {
    r.route.as_ref().unwrap().paths.clone()
}

fn files(r: &cerag_tools::Envelope) -> Vec<String> {
    r.results
        .iter()
        .map(|i| i.citation.split(':').next().unwrap().to_string())
        .collect()
}

fn model_calls(e: &cerag_tools::Engine) -> u64 {
    e.gateway.stats.self_hosted_calls.load(Ordering::Relaxed)
        + e.gateway.stats.external_calls.load(Ordering::Relaxed)
}

/// Any JSON array of 32 or more numbers: something shaped like a vector.
fn has_vector(v: &Value) -> bool {
    match v {
        Value::Array(a) => (a.len() >= 32 && a.iter().all(Value::is_number)) || a.iter().any(has_vector),
        Value::Object(o) => o.values().any(has_vector),
        _ => false,
    }
}

#[test]
fn embedding_timeout_reports_lexical_degradation_and_recovers() {
    use cerag_models::{EmbedRequest, EmbedResponse, ModelError, ModelInfo};
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    struct Provider {
        local: HashEmbedder,
        stalled: AtomicBool,
    }

    impl EmbeddingProvider for Provider {
        fn info(&self) -> &ModelInfo {
            self.local.info()
        }

        fn embed(&self, req: &EmbedRequest, key: Option<&str>) -> Result<EmbedResponse, ModelError> {
            if self.stalled.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(100));
                return Err(ModelError::Transport("drill embedding timeout".into()));
            }
            self.local.embed(req, key)
        }
    }

    let mut e = env();
    let provider = Arc::new(Provider {
        local: HashEmbedder::new(256),
        stalled: AtomicBool::new(true),
    });
    e.engine.embedders = vec![provider.clone()];
    let query = json!({"query": "apply tax to invoice lines"});
    let t = Instant::now();
    let degraded = ok(&e.engine, "search", query.clone());
    eprintln!("lexical response after provider timeout: {:?}", t.elapsed());
    assert!(
        degraded
            .notes
            .iter()
            .any(|note| note.contains("drill embedding timeout")),
        "{:?}",
        degraded.notes
    );
    assert!(files(&degraded).iter().any(|p| p == "src/billing/invoice.py"));
    assert!(
        degraded
            .results
            .iter()
            .all(|hit| hit.reason.as_deref().is_none_or(|r| !r.contains("dense")))
    );

    provider.stalled.store(false, Ordering::Relaxed);
    let t = Instant::now();
    let recovered = ok(&e.engine, "search", query);
    eprintln!("dense response after provider recovery: {:?}", t.elapsed());
    assert!(
        recovered
            .notes
            .iter()
            .all(|note| !note.contains("dense retrieval did not run"))
    );
    assert!(
        recovered
            .results
            .iter()
            .any(|hit| hit.reason.as_deref().is_some_and(|r| r.contains("dense")))
    );
}

#[test]
fn concept_queries_run_dense_retrieval_and_exact_ones_never_call_a_model() {
    let env = env();
    let e = &env.engine;
    let before = model_calls(e);
    let r = ok(e, "search", json!({"query": "apply tax to invoice lines"}));
    let paths = route_paths(&r);
    assert!(
        paths.contains(&"dense".into()) && paths.contains(&"ranked".into()),
        "{paths:?}"
    );
    assert_eq!(files(&r)[0], "src/billing/invoice.py", "{:?}", files(&r));
    assert!(
        r.results
            .iter()
            .any(|i| i.reason.as_deref().is_some_and(|w| w.contains("dense"))),
        "a dense hit"
    );
    assert_eq!(model_calls(e), before + 1, "one query embedding");
    assert!(
        !has_vector(&serde_json::to_value(&r).unwrap()),
        "no vector in any result (SEC-083)"
    );
    // Every dense citation validates, and the empty file is never cited.
    let r = ok(
        e,
        "search",
        json!({"query": "typed billing marker", "mode": "semantic", "limit": 20}),
    );
    assert!(
        !files(&r).contains(&"src/billing/py.typed".to_string()),
        "{:?}",
        files(&r)
    );
    let cites: Vec<String> = r.results.iter().map(|i| i.citation.clone()).collect();
    let v = ok(e, "validate", json!({"text": cites.join("\n")}));
    match &v.results[0].data {
        cerag_tools::envelope::Data::Status { status } => {
            assert_eq!(status["valid"], status["checked"], "{status}")
        }
        other => panic!("{other:?}"),
    }
    // Path, Identifier, Literal and Regex queries never reach an embedding model (TOOL-051).
    let before = model_calls(e);
    for q in [
        json!({"query": "retry_with_backoff"}),
        json!({"query": "InvoiceTotals.total"}),
        json!({"query": "src/auth/session.py"}),
        json!({"query": "\"growing delay\""}),
        json!({"query": "def \\w+_session"}),
        json!({"query": "validate_session", "mode": "symbol"}),
    ] {
        let r = ok(e, "search", q.clone());
        assert!(!route_paths(&r).iter().any(|p| p.starts_with("dense")), "{q}");
    }
    assert_eq!(model_calls(e), before, "no model call for exact queries");
}

#[test]
fn filters_apply_inside_the_dense_search() {
    let env = env();
    let e = &env.engine;
    let r = ok(
        e,
        "search",
        json!({"query": "network failures and delays", "mode": "semantic", "paths": ["src/auth/**"]}),
    );
    assert_eq!(route_paths(&r), ["dense", "dense_text"]);
    assert!(!r.results.is_empty());
    assert!(
        files(&r).iter().all(|f| f.starts_with("src/auth/")),
        "{:?}",
        files(&r)
    );
}

#[test]
fn change_questions_also_search_documentation_and_queries_are_expanded() {
    let env = env();
    let e = &env.engine;
    let r = ok(
        e,
        "search",
        json!({"query": "how do the billing module and the network layer fit together"}),
    );
    assert_eq!(format!("{:?}", r.route.as_ref().unwrap().class), "Change");
    assert!(route_paths(&r).contains(&"dense_text".into()));
    assert!(
        files(&r).contains(&"docs/architecture.md".into()),
        "{:?}",
        files(&r)
    );
    assert!(r.notes.iter().any(|n| n.contains("`graph`, `impact`")));
    // "backoff" is a subtoken of an identifier: the expansion finds the function by its name.
    let r = ok(e, "search", json!({"query": "where is the backoff for calls"}));
    assert!(route_paths(&r).contains(&"expanded".into()));
    assert!(files(&r).contains(&"src/net/retry.py".into()), "{:?}", files(&r));
}

#[test]
fn reranking_runs_for_concept_routes_only() {
    let mut env = env();
    env.engine.reranker = Some(Arc::new(HashEmbedder::new(256)));
    let e = &env.engine;
    let r = ok(
        e,
        "search",
        json!({"query": "check that a session token has not expired"}),
    );
    assert!(
        r.results[0]
            .reason
            .as_deref()
            .is_some_and(|w| w.contains("reranked #1")),
        "{:?}",
        r.results[0].reason
    );
    let r = ok(e, "search", json!({"query": "validate_session"}));
    assert!(
        r.results
            .iter()
            .all(|i| !i.reason.as_deref().unwrap_or("").contains("reranked"))
    );
    // Without a vector layer, dense retrieval says so and lexical search still answers.
    let fx = fixture::indexed();
    let r = call(
        &fx.engine,
        "search",
        json!({"query": "parse configuration", "mode": "hybrid"}),
    )
    .unwrap();
    assert!(r.notes.iter().any(|n| n.contains("not built")));
    assert!(!r.results.is_empty());
}

#[test]
fn retrieval_layers_switch_off_dense_and_on_graph_expansion() {
    let mut env = env();
    // B2: no dense layer, so no dense path and no model call.
    env.engine.layers.dense = false;
    let before = model_calls(&env.engine);
    let r = ok(
        &env.engine,
        "search",
        json!({"query": "apply tax to invoice lines"}),
    );
    assert!(
        !route_paths(&r).iter().any(|p| p.starts_with("dense")),
        "{:?}",
        route_paths(&r)
    );
    assert_eq!(model_calls(&env.engine), before);
    // Expansion: one hop along resolved calls from the top candidates adds the caller's file, which
    // shares no word with the query. (Dense retrieval would find every file of this small fixture.)
    let r = ok(&env.engine, "search", json!({"query": "applies tax"}));
    assert!(
        !files(&r).contains(&"src/reports/monthly.py".to_string()),
        "{:?}",
        files(&r)
    );
    env.engine.layers.graph_expansion = true;
    let r = ok(
        &env.engine,
        "search",
        json!({"query": "applies tax", "limit": 20}),
    );
    let graph: Vec<(String, String)> = r
        .results
        .iter()
        .filter(|i| i.reason.as_deref().is_some_and(|w| w.starts_with("graph:")))
        .map(|i| (i.citation.clone(), i.reason.clone().unwrap_or_default()))
        .collect();
    assert!(
        graph.iter().any(|(c, _)| c.starts_with("src/reports/monthly.py")),
        "{graph:?} in {:?}",
        files(&r)
    );
}
