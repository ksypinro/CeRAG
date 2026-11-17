//! A self-hosted text-embeddings-inference server (`/embed`, `/rerank`): open-weight models in our own
//! infrastructure, no key. The server reports no token usage, so tokens are estimated.

use crate::adapters::estimate_tokens;
use crate::http::{Endpoint, vector};
use crate::{EmbedRequest, EmbedResponse, EmbeddingProvider, InputType, ModelError, ModelInfo, Reranker};
use serde_json::json;

/// A self-hosted model.
#[derive(Debug, Clone)]
pub struct Tei {
    endpoint: Endpoint,
    info: ModelInfo,
}

impl Tei {
    /// A model served at an endpoint.
    pub fn new(endpoint: Endpoint, info: ModelInfo) -> Self {
        Self { endpoint, info }
    }
}

impl EmbeddingProvider for Tei {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn embed(&self, req: &EmbedRequest, _key: Option<&str>) -> Result<EmbedResponse, ModelError> {
        // The model's instructions are added here: the server embeds what it is given.
        let prefix = match req.input_type {
            InputType::Query => self.info.query_instruction.as_deref(),
            InputType::Document => self.info.document_instruction.as_deref(),
        }
        .unwrap_or("");
        let inputs: Vec<String> = req.inputs.iter().map(|t| format!("{prefix}{t}")).collect();
        let v = self.endpoint.post(
            "/embed",
            &[],
            &json!({"inputs": inputs, "truncate": true, "normalize": true}),
        )?;
        let vectors = v
            .as_array()
            .ok_or_else(|| ModelError::Provider("the response is not a list of vectors".into()))?
            .iter()
            .map(vector)
            .collect::<Result<Vec<_>, _>>()?;
        if vectors.len() != inputs.len() {
            return Err(ModelError::Provider(
                "vector count differs from input count".into(),
            ));
        }
        Ok(EmbedResponse {
            vectors,
            input_tokens: estimate_tokens(&inputs),
        })
    }
}

impl Reranker for Tei {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn rerank(&self, query: &str, documents: &[String], _key: Option<&str>) -> Result<Vec<f32>, ModelError> {
        let v = self
            .endpoint
            .post("/rerank", &[], &json!({"query": query, "texts": documents}))?;
        let mut out = vec![f32::NEG_INFINITY; documents.len()];
        for d in v.as_array().into_iter().flatten() {
            let i = d["index"].as_u64().unwrap_or(u64::MAX) as usize;
            if let Some(slot) = out.get_mut(i) {
                *slot = d["score"].as_f64().unwrap_or(0.0) as f32;
            }
        }
        Ok(out)
    }
}
