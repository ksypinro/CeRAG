//! A deterministic embedder built in: feature hashing of code tokens and character trigrams into a
//! fixed number of dimensions, normalised. It needs no weights and no network, so it serves
//! air-gapped tests and development and keeps the pipeline exercised end to end. It is not a learned
//! model: its vectors capture lexical overlap only, and it is never a production default for dense
//! retrieval quality (BP-31 qualifies open-weight models).

use crate::adapters::estimate_tokens;
use crate::{
    DataClass, EmbedRequest, EmbedResponse, EmbeddingProvider, ModelError, ModelInfo, ModelKind,
    Quantization, Reranker, Similarity, normalise,
};

/// The built-in embedder.
#[derive(Debug, Clone)]
pub struct HashEmbedder {
    info: ModelInfo,
}

impl HashEmbedder {
    /// An embedder with `dims` dimensions.
    pub fn new(dims: u32) -> Self {
        Self {
            info: ModelInfo {
                provider: "local".into(),
                id: "cerag-hash-embed".into(),
                version: "1".into(),
                kind: ModelKind::Embedding,
                dimensions: vec![dims],
                max_input_tokens: 8_192,
                query_instruction: None,
                document_instruction: None,
                similarity: Similarity::Cosine,
                quantization: vec![Quantization::F32, Quantization::I8],
                usd_per_mtok_in: Some(0.0),
                usd_per_mtok_out: None,
                data_class: DataClass::SelfHosted,
            },
        }
    }

    fn features(text: &str) -> Vec<String> {
        let mut out = Vec::new();
        let lower = text.to_lowercase();
        // Identifiers and their parts.
        let mut word = String::new();
        for c in text.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() || c == '_' {
                word.push(c);
                continue;
            }
            if !word.is_empty() {
                out.push(format!("w:{}", word.to_lowercase()));
                let mut part = String::new();
                for ch in word.chars() {
                    if (ch == '_' || ch.is_uppercase()) && !part.is_empty() {
                        out.push(format!("p:{}", part.to_lowercase()));
                        part.clear();
                    }
                    if ch != '_' {
                        part.push(ch);
                    }
                }
                if !part.is_empty() {
                    out.push(format!("p:{}", part.to_lowercase()));
                }
                word.clear();
            }
        }
        let chars: Vec<char> = lower.chars().filter(|c| !c.is_whitespace()).collect();
        for w in chars.windows(3) {
            out.push(format!("t:{}{}{}", w[0], w[1], w[2]));
        }
        out
    }

    fn vector(&self, text: &str) -> Vec<f32> {
        let dims = self.info.dimensions[0] as usize;
        let mut v = vec![0f32; dims];
        for f in Self::features(text) {
            let h = blake3::hash(f.as_bytes());
            let b = h.as_bytes();
            let i = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize % dims;
            let sign = if b[4] & 1 == 0 { 1.0 } else { -1.0 };
            // Word features weigh more than trigrams.
            let w = if f.starts_with("t:") { 0.5 } else { 1.0 };
            v[i] += sign * w;
        }
        normalise(&mut v);
        v
    }
}

impl EmbeddingProvider for HashEmbedder {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn embed(&self, req: &EmbedRequest, _key: Option<&str>) -> Result<EmbedResponse, ModelError> {
        Ok(EmbedResponse {
            vectors: req.inputs.iter().map(|t| self.vector(t)).collect(),
            input_tokens: estimate_tokens(&req.inputs),
        })
    }
}

impl Reranker for HashEmbedder {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn rerank(&self, query: &str, documents: &[String], _key: Option<&str>) -> Result<Vec<f32>, ModelError> {
        let q = self.vector(query);
        Ok(documents
            .iter()
            .map(|d| self.vector(d).iter().zip(&q).map(|(a, b)| a * b).sum())
            .collect())
    }
}
