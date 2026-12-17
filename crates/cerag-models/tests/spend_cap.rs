//! The spend cap (BP-31, Section 1.5 of the plan): an external call is sent only when its estimated cost
//! fits under the cap after everything already spent; the ledger carries spend across processes; a
//! model without a price is refused under a cap; self-hosted models are never capped.

use cerag_core::config::ExternalProcessing;
use cerag_models::adapters::{local::HashEmbedder, openrouter};
use cerag_models::gateway::{Approval, Caller, Gateway, MemoryKeys, Register, Secret, SpendCap};
use cerag_models::mock::MockProvider;
use cerag_models::{DataClass, InputType, ModelError};
use std::collections::BTreeMap;
use std::sync::Arc;

fn gateway(cap: Arc<SpendCap>) -> Gateway {
    let register = Register::new([Approval {
        provider: openrouter::PROVIDER.into(),
        data_class: DataClass::EmbeddingsOnly,
        approved_by: "test".into(),
        approved_on: "2026-11-17".into(),
    }]);
    let mut keys = BTreeMap::new();
    keys.insert(
        ("local".to_string(), openrouter::PROVIDER.to_string()),
        Secret::new("k"),
    );
    Gateway::new(
        register,
        Arc::new(MemoryKeys(keys)),
        Arc::new(|_| ExternalProcessing::EmbeddingsOnly),
    )
    .with_cap(cap)
}

fn caller() -> Caller {
    Caller {
        tenant: "local".into(),
        repo: "public/eval".into(),
        task_class: Some("bakeoff".into()),
        task_id: None,
    }
}

#[test]
fn the_cap_refuses_before_sending_and_the_ledger_carries_spend_across_processes() {
    let m = MockProvider::start(8);
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("spend.jsonl");
    let endpoint = openrouter::endpoint(&m.url).unwrap();
    let mut info = openrouter::candidate_by_id("openai/text-embedding-3-small")
        .unwrap()
        .info;
    info.dimensions = vec![8];
    let model = openrouter::embedding(endpoint, info);
    // 400 characters: 100 tokens at $0.02 per million, $0.000002 a call.
    let text = vec!["x".repeat(400)];
    let cap = Arc::new(SpendCap::new(0.000_003, Some(ledger.clone())).unwrap());
    let g = gateway(cap.clone());
    g.embed(&model, &caller(), &text, InputType::Document, None)
        .unwrap();
    assert!((cap.spent() - 0.000_002).abs() < 1e-12, "{}", cap.spent());
    let err = g
        .embed(&model, &caller(), &text, InputType::Document, None)
        .unwrap_err();
    assert!(
        matches!(&err, ModelError::Refused(e) if e.contains("spend cap")),
        "{err}"
    );
    assert_eq!(m.count(), 1, "the refused call sent nothing");
    // A new process reads what was spent.
    let again = SpendCap::new(0.000_003, Some(ledger.clone())).unwrap();
    assert!((again.spent() - 0.000_002).abs() < 1e-12);
    let line = std::fs::read_to_string(&ledger).unwrap();
    assert!(
        line.contains("\"provider\":\"openrouter\"") && !line.contains("xxxx"),
        "no content: {line}"
    );
    // Self-hosted models are not capped.
    let local = HashEmbedder::new(16);
    let g = gateway(Arc::new(SpendCap::new(0.0, None).unwrap()));
    g.embed(&local, &caller(), &text, InputType::Document, None)
        .unwrap();
}

#[test]
fn an_unpriced_model_and_a_token_priced_reranker_are_bounded() {
    let m = MockProvider::start(8);
    let endpoint = openrouter::endpoint(&m.url).unwrap();
    let mut info = openrouter::candidate_by_id("baai/bge-base-en-v1.5").unwrap().info;
    info.usd_per_mtok_in = None;
    let model = openrouter::embedding(endpoint.clone(), info);
    let g = gateway(Arc::new(SpendCap::new(2.0, None).unwrap()));
    let err = g
        .embed(&model, &caller(), &["q".to_string()], InputType::Query, None)
        .unwrap_err();
    assert!(err.to_string().contains("no known price"), "{err}");
    assert_eq!(m.count(), 0);
    // A reranker billed per token: the mock reports 10 tokens, at $0.02 per million.
    let cap = Arc::new(SpendCap::new(2.0, None).unwrap());
    let g = gateway(cap.clone());
    let rerank = openrouter::Rerank::new(
        endpoint,
        openrouter::candidate_by_id("cohere/rerank-5-fast").unwrap().info,
    );
    let docs: Vec<String> = vec!["retry with backoff".into(), "other".into()];
    let s = g.rerank(&rerank, &caller(), "retry", &docs).unwrap();
    assert!(s[0] > s[1]);
    assert!((cap.spent() - 10.0 * 0.02 / 1e6).abs() < 1e-12, "{}", cap.spent());
}

#[test]
fn parallel_callers_write_whole_ledger_lines() {
    let m = MockProvider::start(8);
    let dir = tempfile::tempdir().unwrap();
    let ledger = dir.path().join("spend.jsonl");
    let mut info = openrouter::candidate_by_id("openai/text-embedding-3-small")
        .unwrap()
        .info;
    info.dimensions = vec![8];
    let model = openrouter::embedding(openrouter::endpoint(&m.url).unwrap(), info);
    let cap = Arc::new(SpendCap::new(1.0, Some(ledger.clone())).unwrap());
    let g = gateway(cap.clone());
    std::thread::scope(|s| {
        for t in 0..8 {
            let (g, model) = (&g, &model);
            s.spawn(move || {
                for i in 0..10 {
                    let text = vec![format!("text {t} {i}")];
                    g.embed(model, &caller(), &text, InputType::Document, None)
                        .unwrap();
                }
            });
        }
    });
    let text = std::fs::read_to_string(&ledger).unwrap();
    assert_eq!(text.lines().count(), 80);
    // Every line is one record, and a new process reads them all.
    assert!(text.lines().all(|l| l.matches("\"at\"").count() == 1));
    let again = SpendCap::new(1.0, Some(ledger)).unwrap();
    assert!((again.spent() - cap.spent()).abs() < 1e-12);
}
