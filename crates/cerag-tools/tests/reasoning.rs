//! Research-stage retrieval layers (BP-56, RET-065, RET-068) with a scripted chat model: off by
//! default; reasoning reranking runs for multi-hop and "why" questions only under `Auto`; decomposition
//! and hypothetical code add ranked paths on Change routes; an unreadable answer keeps the order.

mod fixture;

use cerag_models::{
    ChatProvider, ChatRequest, ChatResponse, DataClass, ModelError, ModelInfo, ModelKind, Quantization,
    Similarity,
};
use cerag_tools::Trigger;
use serde_json::json;
use std::sync::{Arc, Mutex};

struct Scripted {
    info: ModelInfo,
    seen: Mutex<Vec<ChatRequest>>,
    readable: bool,
}

impl Scripted {
    fn new(readable: bool) -> Arc<Self> {
        Arc::new(Self {
            info: ModelInfo {
                provider: "scripted".into(),
                id: "reasoner".into(),
                version: "1".into(),
                kind: ModelKind::Chat,
                dimensions: Vec::new(),
                max_input_tokens: 100_000,
                query_instruction: None,
                document_instruction: None,
                similarity: Similarity::Cosine,
                quantization: vec![Quantization::F32],
                usd_per_mtok_in: None,
                usd_per_mtok_out: None,
                data_class: DataClass::SelfHosted,
            },
            seen: Mutex::new(Vec::new()),
            readable,
        })
    }

    fn systems(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|r| r.system.clone())
            .collect()
    }
}

impl ChatProvider for Scripted {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn complete(&self, req: &ChatRequest, _key: Option<&str>) -> Result<ChatResponse, ModelError> {
        self.seen.lock().unwrap().push(req.clone());
        let text = if req.system.contains("rank code search results") {
            // The reverse of the order shown.
            let prompt = &req.messages[0].content;
            let n = (1..=50)
                .take_while(|i| prompt.contains(&format!("[{i}]")))
                .count();
            let order: Vec<String> = (1..=n).rev().map(|i| i.to_string()).collect();
            if self.readable {
                format!(
                    "The question needs the caller and the callee.\nORDER: {}",
                    order.join(", ")
                )
            } else {
                "I think the first one.".into()
            }
        } else if req.system.contains("split a change request") {
            "- parse_config\n- HttpServer handle_request".into()
        } else {
            "```python\ndef handle_request(self, req):\n    return route(req)\n```".into()
        };
        Ok(ChatResponse {
            text,
            input_tokens: 100,
            output_tokens: 10,
            ..Default::default()
        })
    }
}

fn paths(env: &cerag_tools::Envelope) -> Vec<String> {
    env.results
        .iter()
        .map(|r| r.citation.split(':').next().unwrap_or_default().to_string())
        .collect()
}

const WHY: &str = "why does handle_request call route";

#[test]
fn without_a_model_nothing_runs_and_with_one_only_the_rerank_does() {
    let mut fx = fixture::indexed();
    let base = fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    assert!(!base.results.is_empty());
    assert!(
        base.notes
            .iter()
            .all(|n| !n.contains("reasoning") && !n.contains("decomposition")),
        "{:?}",
        base.notes
    );
    // A reasoner attached with the default layers: the gate-enabled rerank runs (BP-56); the
    // decomposition and hypothetical code it kept off do not.
    let model = Scripted::new(true);
    fx.engine.reasoner = Some(model.clone());
    let env = fixture::ok(&fx.engine, "search", json!({"query": "request handler route"}));
    assert!(!env.results.is_empty());
    let systems = model.systems();
    assert_eq!(systems.len(), 1, "{systems:?}");
    assert!(systems[0].contains("rank code search results"), "{systems:?}");
    // Off turns it off.
    fx.engine.layers.reasoning_rerank = Trigger::Off;
    fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    assert_eq!(model.systems().len(), 1, "no call with every layer off");
}

#[test]
fn reasoning_rerank_reorders_multi_hop_questions_only() {
    let mut fx = fixture::indexed();
    let base = fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    let model = Scripted::new(true);
    fx.engine.reasoner = Some(model.clone());
    fx.engine.layers.reasoning_rerank = Trigger::Auto;
    let env = fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    assert_eq!(model.systems().len(), 1, "one listwise call");
    let (before, after) = (paths(&base), paths(&env));
    assert!(before.len() > 1, "{before:?}");
    let shown = before.len().min(20);
    let mut reversed: Vec<String> = before[..shown].to_vec();
    reversed.reverse();
    // Hits of one file may be several; the order of their files follows the model's.
    assert_eq!(after.first(), reversed.first(), "{before:?} -> {after:?}");
    assert!(
        env.results[0]
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("reasoned #1"))
    );
    // The candidates went to the model with their paths, within the budget.
    let prompt = model.seen.lock().unwrap()[0].messages[0].content.clone();
    assert!(prompt.starts_with("Question:\nwhy does handle_request call route"));
    assert!(prompt.contains("path: src/server.py"));
    // A plain concept question does not trigger it under Auto.
    fixture::ok(&fx.engine, "search", json!({"query": "request handler route"}));
    assert_eq!(model.systems().len(), 1);
    // Always does.
    fx.engine.layers.reasoning_rerank = Trigger::Always;
    fixture::ok(&fx.engine, "search", json!({"query": "request handler route"}));
    assert_eq!(model.systems().len(), 2);
}

#[test]
fn an_unreadable_ranking_keeps_the_order_and_says_so() {
    let mut fx = fixture::indexed();
    let base = fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    fx.engine.reasoner = Some(Scripted::new(false));
    fx.engine.layers.reasoning_rerank = Trigger::Auto;
    let env = fixture::ok(&fx.engine, "search", json!({"query": WHY}));
    assert_eq!(paths(&env), paths(&base));
    assert!(
        env.notes
            .iter()
            .any(|n| n.starts_with("reasoning rerank did not run")),
        "{:?}",
        env.notes
    );
}

#[test]
fn decomposition_and_hypothetical_code_add_paths_on_change_routes() {
    let mut fx = fixture::indexed();
    let model = Scripted::new(true);
    fx.engine.reasoner = Some(model.clone());
    fx.engine.layers.reasoning_rerank = Trigger::Off;
    fx.engine.layers.decompose = true;
    fx.engine.layers.hypothetical = true;
    let q = "refactor the configuration loader and the request handler so that both share one retry policy";
    let env = fixture::ok(&fx.engine, "search", json!({"query": q}));
    let route = env.route.as_ref().unwrap();
    assert_eq!(format!("{:?}", route.class), "Change");
    assert!(route.paths.iter().any(|p| p == "salient"), "{:?}", route.paths);
    let systems = model.systems();
    assert_eq!(systems.len(), 2, "one decomposition, one hypothetical");
    // The focused queries find both files the request spans.
    let found = paths(&env);
    assert!(found.iter().any(|p| p == "src/config.rs"), "{found:?}");
    assert!(found.iter().any(|p| p == "src/server.py"), "{found:?}");
    // Concept queries are left alone.
    fixture::ok(&fx.engine, "search", json!({"query": "request handler route"}));
    assert_eq!(model.systems().len(), 2);
}
