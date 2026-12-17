//! Provider contracts (BP-29, NFR-070): every embedding provider passes the same suite: the
//! OpenAI-compatible and Voyage hosted adapters, the self-hosted text-embeddings-inference adapter, and
//! the built-in embedder. Chat and rerank adapters have their own. Hosted adapters run against a local
//! server speaking their protocol: no paid provider is called.

use cerag_models::adapters::{
    anthropic::Anthropic, local::HashEmbedder, openai::OpenAi, openrouter, tei::Tei, voyage::Voyage,
};
use cerag_models::http::Endpoint;
use cerag_models::mock::{MockProvider, mock_vector};
use cerag_models::{
    ChatProvider, ChatRequest, DataClass, EmbedRequest, EmbeddingProvider, InputType, Message, ModelError,
    ModelInfo, ModelKind, Quantization, Reranker, Similarity, ToolDef,
};
use std::time::Duration;

const DIMS: usize = 16;

fn info(provider: &str, kind: ModelKind, class: DataClass) -> ModelInfo {
    ModelInfo {
        provider: provider.into(),
        id: format!("{provider}-model"),
        version: "2026-11".into(),
        kind,
        dimensions: vec![DIMS as u32],
        max_input_tokens: 8_000,
        query_instruction: None,
        document_instruction: None,
        similarity: Similarity::Cosine,
        quantization: vec![Quantization::F32],
        usd_per_mtok_in: Some(0.02),
        usd_per_mtok_out: None,
        data_class: class,
    }
}

fn endpoint(m: &MockProvider) -> Endpoint {
    Endpoint::new(&m.url, false, Duration::from_secs(10)).unwrap()
}

fn texts(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

/// The embedding contract. `exact`: the provider returns the mock's vectors (hosted and self-hosted
/// servers), so order can be checked against them.
fn embedding_contract(
    name: &str,
    p: &dyn EmbeddingProvider,
    key: Option<&str>,
    exact: bool,
    needs_key: bool,
) {
    let inputs = texts(&["fn handle_request(req) {}", "class Server:", "über café ✓"]);
    let req = EmbedRequest {
        inputs: inputs.clone(),
        input_type: InputType::Document,
        dimensions: None,
    };
    let r = p.embed(&req, key).unwrap_or_else(|e| panic!("{name}: {e}"));
    // One vector per input, in input order, at the declared dimensions, unit length.
    assert_eq!(r.vectors.len(), 3, "{name}");
    for (v, t) in r.vectors.iter().zip(&inputs) {
        assert_eq!(v.len(), p.info().dimensions[0] as usize, "{name}");
        let n: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        assert!((n - 1.0).abs() < 1e-3, "{name}: norm {n}");
        if exact {
            assert_eq!(*v, mock_vector(t, DIMS), "{name}: vectors in input order");
        }
    }
    assert!(r.input_tokens > 0, "{name}: tokens reported or estimated");
    // Deterministic: the same text gives the same vector, alone or in a batch.
    let again = p
        .embed(
            &EmbedRequest {
                inputs: vec![inputs[1].clone()],
                input_type: InputType::Document,
                dimensions: None,
            },
            key,
        )
        .unwrap();
    assert_eq!(again.vectors[0], r.vectors[1], "{name}");
    // Errors map onto the common kinds.
    if exact {
        let e = p
            .embed(
                &EmbedRequest {
                    inputs: texts(&["RATE_LIMIT please"]),
                    input_type: InputType::Document,
                    dimensions: None,
                },
                key,
            )
            .unwrap_err();
        assert!(matches!(e, ModelError::RateLimited(_)), "{name}: {e}");
    }
    if needs_key {
        assert!(
            matches!(p.embed(&req, None).unwrap_err(), ModelError::Refused(_)),
            "{name}: a key is required"
        );
    }
}

#[test]
fn every_embedding_provider_passes_the_same_contract() {
    let m = MockProvider::start(DIMS);
    let openai = OpenAi::new(
        endpoint(&m),
        info("openai", ModelKind::Embedding, DataClass::EmbeddingsOnly),
    );
    let voyage = Voyage::new(
        endpoint(&m),
        info("voyage", ModelKind::Embedding, DataClass::EmbeddingsOnly),
    );
    let tei = Tei::new(
        endpoint(&m),
        info("tei", ModelKind::Embedding, DataClass::SelfHosted),
    );
    embedding_contract("openai", &openai, Some("sk-test-openai"), true, true);
    embedding_contract("voyage", &voyage, Some("pa-test-voyage"), true, true);
    embedding_contract("tei", &tei, None, true, false);
    embedding_contract("local", &HashEmbedder::new(DIMS as u32), None, false, false);
    // Keys travel as each protocol wants, only in headers.
    let reqs = m.requests.lock().unwrap().clone();
    let auth = |p: &str| {
        reqs.iter()
            .find(|r| r.body.contains(&format!("{p}-model")))
            .and_then(|r| {
                r.headers
                    .iter()
                    .find(|h| h.0 == "authorization")
                    .map(|h| h.1.clone())
            })
    };
    assert_eq!(auth("openai").as_deref(), Some("Bearer sk-test-openai"));
    assert_eq!(auth("voyage").as_deref(), Some("Bearer pa-test-voyage"));
    assert!(!m.all_bodies().contains("sk-test"), "no key in any body");
    // Voyage sends the input type; dimensions reach the provider.
    assert!(
        reqs.iter()
            .any(|r| r.body.contains("\"input_type\":\"document\""))
    );
    let d8 = openai
        .embed(
            &EmbedRequest {
                inputs: texts(&["x"]),
                input_type: InputType::Query,
                dimensions: Some(8),
            },
            Some("k"),
        )
        .unwrap();
    assert_eq!(d8.vectors[0].len(), 8);
}

#[test]
fn chat_providers_share_a_contract() {
    let m = MockProvider::start(DIMS);
    let openai = OpenAi::new(
        endpoint(&m),
        info("openai", ModelKind::Chat, DataClass::InferenceAllowed),
    );
    let anthropic = Anthropic::new(
        endpoint(&m),
        info("anthropic", ModelKind::Chat, DataClass::InferenceAllowed),
    );
    let req = ChatRequest {
        system: "You answer.".into(),
        messages: vec![Message {
            role: "user".into(),
            content: "where is retry?".into(),
        }],
        tools: vec![ToolDef {
            name: "search".into(),
            description: "Search code".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }],
        max_tokens: 100,
    };
    for (name, p) in [
        ("openai", &openai as &dyn ChatProvider),
        ("anthropic", &anthropic),
    ] {
        let r = p
            .complete(&req, Some("key-123"))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(r.text, "done", "{name}");
        assert_eq!(r.tool_calls.len(), 1, "{name}");
        assert_eq!(r.tool_calls[0].name, "search");
        assert_eq!(r.tool_calls[0].input["query"], "x");
        assert_eq!(
            (r.input_tokens, r.cache_read_tokens, r.output_tokens),
            (120, 100, 8),
            "{name}"
        );
        assert!(matches!(
            p.complete(&req, None).unwrap_err(),
            ModelError::Refused(_)
        ));
    }
    let reqs = m.requests.lock().unwrap().clone();
    let anth = reqs.iter().find(|r| r.path == "/v1/messages").unwrap();
    assert!(anth.headers.contains(&("x-api-key".into(), "key-123".into())));
    assert!(anth.headers.iter().any(|h| h.0 == "anthropic-version"));
    assert!(anth.body.contains("\"input_schema\""), "Anthropic's tool format");
    let oai = reqs.iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    assert!(oai.body.contains("\"type\":\"function\""), "OpenAI's tool format");
}

#[test]
fn rerankers_share_a_contract() {
    let m = MockProvider::start(DIMS);
    let voyage = Voyage::new(
        endpoint(&m),
        info("voyage", ModelKind::Rerank, DataClass::EmbeddingsOnly),
    );
    let tei = Tei::new(
        endpoint(&m),
        info("tei", ModelKind::Rerank, DataClass::SelfHosted),
    );
    let local = HashEmbedder::new(64);
    let or = openrouter::Rerank::new(
        endpoint(&m),
        openrouter::candidate_by_id("cohere/rerank-5-fast").unwrap().info,
    );
    let docs = texts(&[
        "retry with backoff",
        "unrelated text here",
        "retry the request with backoff",
    ]);
    for (name, p, key) in [
        ("voyage", &voyage as &dyn Reranker, Some("k")),
        ("tei", &tei, None),
        ("local", &local, None),
        ("openrouter", &or, Some("k")),
    ] {
        let s = p
            .rerank("retry with backoff", &docs, key)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(s.len(), 3, "{name}");
        assert!(s[0] > s[1] && s[2] > s[1], "{name}: scores in input order: {s:?}");
    }
}

#[test]
fn plain_http_is_refused_except_to_this_machine() {
    assert!(Endpoint::new("http://api.example.com", false, Duration::from_secs(1)).is_err());
    assert!(Endpoint::new("http://127.0.0.1:9", false, Duration::from_secs(1)).is_ok());
    assert!(Endpoint::new("http://tei.internal:80", true, Duration::from_secs(1)).is_ok());
    assert!(Endpoint::new("ftp://x", false, Duration::from_secs(1)).is_err());
}

#[test]
fn openrouter_reports_rerank_tokens_and_prefixes_query_instructions() {
    let m = MockProvider::start(DIMS);
    let rerank = openrouter::Rerank::new(
        endpoint(&m),
        openrouter::candidate_by_id("cohere/rerank-5-fast").unwrap().info,
    );
    assert!(rerank.priced_per_token());
    let (_, tokens) = rerank
        .rerank_metered("q", &texts(&["a", "b"]), Some("k"))
        .unwrap();
    assert_eq!(tokens, Some(10));
    assert!(
        rerank.rerank("q", &texts(&["a"]), None).is_err(),
        "a hosted reranker needs a key"
    );
    let mut info = openrouter::candidate_by_id("baai/bge-base-en-v1.5").unwrap().info;
    info.dimensions = vec![DIMS as u32];
    let emb = openrouter::embedding(endpoint(&m), info);
    for (t, prefixed) in [(InputType::Query, true), (InputType::Document, false)] {
        emb.embed(
            &EmbedRequest {
                inputs: texts(&["parse a config file"]),
                input_type: t,
                dimensions: None,
            },
            Some("k"),
        )
        .unwrap();
        let body = m.requests.lock().unwrap().last().unwrap().body.clone();
        assert_eq!(
            body.contains("Represent this sentence"),
            prefixed,
            "{t:?}: {body}"
        );
    }
}

#[test]
fn reasoning_can_be_switched_off_for_short_replies() {
    let m = MockProvider::start(DIMS);
    let req = ChatRequest {
        system: "You answer.".into(),
        messages: vec![Message {
            role: "user".into(),
            content: "describe".into(),
        }],
        tools: vec![],
        max_tokens: 100,
    };
    let plain = OpenAi::new(
        endpoint(&m),
        info("openai", ModelKind::Chat, DataClass::InferenceAllowed),
    );
    plain.complete(&req, Some("key-123")).unwrap();
    assert!(!m.all_bodies().contains("\"reasoning\""));
    plain.without_reasoning().complete(&req, Some("key-123")).unwrap();
    assert!(m.all_bodies().contains("\"reasoning\":{\"enabled\":false}"));
}
