//! Voyage AI (`/v1/embeddings` with input types, `/v1/rerank`). Bearer authentication.

use crate::http::{Endpoint, u64_at, vector};
use crate::{EmbedRequest, EmbedResponse, EmbeddingProvider, InputType, ModelError, ModelInfo, Reranker};
use serde_json::{Value, json};

/// A Voyage model.
#[derive(Debug, Clone)]
pub struct Voyage {
    endpoint: Endpoint,
    info: ModelInfo,
}

impl Voyage {
    /// A model at an endpoint.
    pub fn new(endpoint: Endpoint, info: ModelInfo) -> Self {
        Self { endpoint, info }
    }
}

fn auth(key: Option<&str>) -> Result<Vec<(&'static str, String)>, ModelError> {
    let key = key.ok_or_else(|| ModelError::Refused("no key for this provider".into()))?;
    Ok(vec![("authorization", format!("Bearer {key}"))])
}

impl EmbeddingProvider for Voyage {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn embed(&self, req: &EmbedRequest, key: Option<&str>) -> Result<EmbedResponse, ModelError> {
        let input_type = match req.input_type {
            InputType::Query => "query",
            InputType::Document => "document",
        };
        let mut body = json!({"model": self.info.id, "input": req.inputs, "input_type": input_type});
        if let Some(d) = req.dimensions {
            body["output_dimension"] = json!(d);
        }
        let v = self.endpoint.post("/v1/embeddings", &auth(key)?, &body)?;
        let mut data: Vec<&Value> = v["data"]
            .as_array()
            .ok_or_else(|| ModelError::Provider("no data in the response".into()))?
            .iter()
            .collect();
        data.sort_by_key(|d| d["index"].as_u64().unwrap_or(0));
        let vectors = data
            .iter()
            .map(|d| vector(&d["embedding"]))
            .collect::<Result<Vec<_>, _>>()?;
        if vectors.len() != req.inputs.len() {
            return Err(ModelError::Provider(
                "vector count differs from input count".into(),
            ));
        }
        Ok(EmbedResponse {
            vectors,
            input_tokens: u64_at(&v, &["usage", "total_tokens"]),
        })
    }
}

impl Reranker for Voyage {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn rerank(&self, query: &str, documents: &[String], key: Option<&str>) -> Result<Vec<f32>, ModelError> {
        let v = self.endpoint.post(
            "/v1/rerank",
            &auth(key)?,
            &json!({"model": self.info.id, "query": query, "documents": documents}),
        )?;
        let mut out = vec![f32::NEG_INFINITY; documents.len()];
        for d in v["data"].as_array().into_iter().flatten() {
            let i = d["index"].as_u64().unwrap_or(u64::MAX) as usize;
            if let Some(slot) = out.get_mut(i) {
                *slot = d["relevance_score"].as_f64().unwrap_or(0.0) as f32;
            }
        }
        Ok(out)
    }
}
