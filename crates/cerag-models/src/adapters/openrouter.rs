//! OpenRouter (BP-31): one key, many providers' embedding and rerank models, behind OpenAI-compatible
//! embeddings (`/api/v1/embeddings`) and a Cohere-style rerank endpoint (`/api/v1/rerank`).
//!
//! [`candidates`] is the BP-31 bake-off's list, with OpenRouter's prices on 2026-11-17, licences and
//! whether the weights are open (a model with open weights can be self-hosted for air-gapped use once
//! qualified). OpenRouter is registered for embeddings and reranking only, and BP-31 sends it public
//! data only.

use crate::adapters::openai::OpenAi;
use crate::http::{Endpoint, u64_at};
use crate::{DataClass, ModelError, ModelInfo, ModelKind, Quantization, Reranker, Similarity};
use serde_json::json;
use std::time::Duration;

/// OpenRouter's API base (the adapters add `/v1/...`).
pub const BASE: &str = "https://openrouter.ai/api";

/// The provider name in the register and in `CERAG_KEY_OPENROUTER`.
pub const PROVIDER: &str = "openrouter";

/// Prices and model list as read on this date.
pub const PRICED_ON: &str = "2026-11-17";

/// A bake-off candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    /// What the model declares.
    pub info: ModelInfo,
    /// Licence of the weights, or `proprietary`.
    pub licence: &'static str,
    /// Whether the weights are published (self-hostable).
    pub open_weights: bool,
}

#[allow(clippy::too_many_arguments)]
fn candidate(
    id: &str,
    kind: ModelKind,
    dims: u32,
    max_input: u32,
    usd_per_mtok: f64,
    query_instruction: Option<&str>,
    licence: &'static str,
    open_weights: bool,
) -> Candidate {
    Candidate {
        info: ModelInfo {
            provider: PROVIDER.into(),
            id: id.into(),
            version: PRICED_ON.into(),
            kind,
            dimensions: if dims == 0 { Vec::new() } else { vec![dims] },
            max_input_tokens: max_input,
            query_instruction: query_instruction.map(str::to_string),
            document_instruction: None,
            similarity: Similarity::Cosine,
            quantization: vec![Quantization::F32, Quantization::I8],
            usd_per_mtok_in: Some(usd_per_mtok),
            usd_per_mtok_out: None,
            data_class: DataClass::EmbeddingsOnly,
        },
        licence,
        open_weights,
    }
}

/// The BP-31 candidates: three hosted embedding models, three with open weights, and two rerankers.
pub fn candidates() -> Vec<Candidate> {
    use ModelKind::{Embedding, Rerank};
    vec![
        candidate(
            "openai/text-embedding-3-small",
            Embedding,
            1536,
            8192,
            0.02,
            None,
            "proprietary",
            false,
        ),
        candidate(
            "mongodb/voyage-4-lite",
            Embedding,
            1024,
            32000,
            0.02,
            None,
            "proprietary",
            false,
        ),
        candidate(
            "mongodb/voyage-code-4",
            Embedding,
            1024,
            32000,
            0.12,
            None,
            "proprietary",
            false,
        ),
        candidate(
            "qwen/qwen3-embedding-4b",
            Embedding,
            2560,
            32768,
            0.02,
            Some("Instruct: Given a code search query, retrieve the code that answers it\nQuery: "),
            "Apache-2.0",
            true,
        ),
        candidate(
            "baai/bge-base-en-v1.5",
            Embedding,
            768,
            512,
            0.005,
            Some("Represent this sentence for searching relevant passages: "),
            "MIT",
            true,
        ),
        candidate(
            "sentence-transformers/all-minilm-l6-v2",
            Embedding,
            384,
            512,
            0.005,
            None,
            "Apache-2.0",
            true,
        ),
        candidate(
            "cohere/rerank-5-fast",
            Rerank,
            0,
            4096,
            0.02,
            None,
            "proprietary",
            false,
        ),
        candidate(
            "nvidia/nemotron-3.5-rerank-8b:free",
            Rerank,
            0,
            32768,
            0.0,
            None,
            "NVIDIA Open Model License",
            true,
        ),
    ]
}

/// A candidate by id.
pub fn candidate_by_id(id: &str) -> Option<Candidate> {
    candidates().into_iter().find(|c| c.info.id == id)
}

/// The endpoint at `base` (OpenRouter's, or a local stand-in in tests).
pub fn endpoint(base: &str) -> Result<Endpoint, ModelError> {
    Endpoint::new(base, false, Duration::from_secs(120))
}

/// An embedding model through OpenRouter's OpenAI-compatible endpoint.
pub fn embedding(endpoint: Endpoint, info: ModelInfo) -> OpenAi {
    OpenAi::new(endpoint, info)
}

/// A rerank model through OpenRouter.
#[derive(Debug, Clone)]
pub struct Rerank {
    endpoint: Endpoint,
    info: ModelInfo,
}

impl Rerank {
    /// A model at an endpoint.
    pub fn new(endpoint: Endpoint, info: ModelInfo) -> Self {
        Self { endpoint, info }
    }
}

impl Reranker for Rerank {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn rerank(&self, query: &str, documents: &[String], key: Option<&str>) -> Result<Vec<f32>, ModelError> {
        Ok(self.rerank_metered(query, documents, key)?.0)
    }

    fn priced_per_token(&self) -> bool {
        true
    }

    fn rerank_metered(
        &self,
        query: &str,
        documents: &[String],
        key: Option<&str>,
    ) -> Result<(Vec<f32>, Option<u64>), ModelError> {
        let key = key.ok_or_else(|| ModelError::Refused("no key for this provider".into()))?;
        let v = self.endpoint.post(
            "/v1/rerank",
            &[("authorization", format!("Bearer {key}"))],
            &json!({"model": self.info.id, "query": query, "documents": documents, "top_n": documents.len()}),
        )?;
        let results = v["results"]
            .as_array()
            .ok_or_else(|| ModelError::Provider("no results in the rerank response".into()))?;
        let mut out = vec![f32::NEG_INFINITY; documents.len()];
        for r in results {
            let i = r["index"].as_u64().unwrap_or(u64::MAX) as usize;
            if let Some(slot) = out.get_mut(i) {
                *slot = r["relevance_score"].as_f64().unwrap_or(0.0) as f32;
            }
        }
        let tokens = [
            u64_at(&v, &["usage", "total_tokens"]),
            u64_at(&v, &["usage", "prompt_tokens"]),
        ]
        .into_iter()
        .find(|t| *t > 0);
        Ok((out, tokens))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bake_off_has_three_hosted_and_three_open_embedding_models_all_priced() {
        let c = candidates();
        let emb: Vec<&Candidate> = c.iter().filter(|c| c.info.kind == ModelKind::Embedding).collect();
        assert_eq!(emb.iter().filter(|c| c.open_weights).count(), 3);
        assert_eq!(emb.iter().filter(|c| !c.open_weights).count(), 3);
        assert!(c.iter().all(|c| c.info.usd_per_mtok_in.is_some()));
        assert!(c.iter().all(|c| c.info.data_class == DataClass::EmbeddingsOnly));
        assert!(candidate_by_id("cohere/rerank-5-fast").is_some());
    }
}
