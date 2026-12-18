//! The model gateway (BP-29: RET-034, RET-035, NFR-070, SEC-033, SEC-065, SEC-066): the one path through
//! which CERAG talks to any model.
//!
//! - **Interfaces** ([`EmbeddingProvider`], [`ChatProvider`], [`Reranker`]): one each for embedding
//!   models, tool-calling models and rerankers. Each model declares what RET-034 asks: id and version,
//!   dimensions, input limit, query and document instructions, similarity, quantization, cost and
//!   data-handling class.
//! - **Adapters**: OpenAI-compatible ([`adapters::openai`]: embeddings and chat), Voyage
//!   ([`adapters::voyage`]: embeddings and reranking), Anthropic ([`adapters::anthropic`]: chat), and
//!   self-hosted ([`adapters::tei`]: a text-embeddings-inference server; [`adapters::local`]: a
//!   deterministic embedder built in, for air-gapped tests and development).
//! - **The gateway** ([`gateway`]): the provider register and approvals, each repository's
//!   external-processing policy, redaction before anything leaves the process, and key custody.
//! - **The embedding pipeline** ([`pipeline`]): exclusions, a content-addressed cache, batching, rate
//!   limits and metering.
//! - **Weights** ([`bundle`]): self-hosted models pinned by hash, from formats that cannot run code;
//!   the air-gapped bundle.
//!
//! Nothing in this crate calls a paid provider in tests: hosted adapters are tested against local
//! servers speaking their protocols.

pub mod adapters;
pub mod bundle;
pub mod config;
pub mod gateway;
pub mod http;
pub mod mock;
pub mod pipeline;
pub mod reasoning;
pub mod trace_ranker;

use serde::{Deserialize, Serialize};

/// How a provider may be used, from the data-handling register (`docs/providers.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DataClass {
    /// Runs inside our infrastructure: allowed for every repository.
    SelfHosted,
    /// An external provider approved for embeddings and reranking only.
    EmbeddingsOnly,
    /// An external provider approved for embeddings, reranking and generation.
    InferenceAllowed,
}

/// What a model does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// Text to vectors.
    Embedding,
    /// Tool-calling language model.
    Chat,
    /// Query-document scoring.
    Rerank,
}

/// How vectors compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Similarity {
    /// Cosine (vectors are normalised).
    Cosine,
    /// Dot product.
    Dot,
}

/// Storage precisions a model's vectors support.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quantization {
    /// 32-bit floats.
    F32,
    /// 8-bit integers with a scale per vector.
    I8,
}

/// What a model declares (RET-034). The id and version go into the generation's manifest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelInfo {
    /// Provider name, as in the register.
    pub provider: String,
    /// Model id.
    pub id: String,
    /// Version (a dated snapshot, or the weights' hash for self-hosted models).
    pub version: String,
    /// Kind.
    pub kind: ModelKind,
    /// Dimensions offered (the first is the default).
    pub dimensions: Vec<u32>,
    /// Largest input, in tokens.
    pub max_input_tokens: u32,
    /// Prefix for queries, when the model wants one.
    pub query_instruction: Option<String>,
    /// Prefix for documents.
    pub document_instruction: Option<String>,
    /// Similarity.
    pub similarity: Similarity,
    /// Storage precisions.
    pub quantization: Vec<Quantization>,
    /// USD per million input tokens, when known.
    pub usd_per_mtok_in: Option<f64>,
    /// USD per million output tokens (chat), when known.
    pub usd_per_mtok_out: Option<f64>,
    /// Data-handling class.
    pub data_class: DataClass,
}

impl ModelInfo {
    /// `provider/id@version`: the identity recorded with every vector.
    pub fn key(&self) -> String {
        format!("{}/{}@{}", self.provider, self.id, self.version)
    }
}

/// What a text is, for models with separate query and document formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    /// A search query.
    Query,
    /// A document (a chunk).
    Document,
}

/// An embedding request, already redacted and allowed by the gateway.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedRequest {
    /// Texts.
    pub inputs: Vec<String>,
    /// Their type.
    pub input_type: InputType,
    /// Dimensions wanted, when the model offers several.
    pub dimensions: Option<u32>,
}

/// Vectors, in input order, and the tokens billed.
#[derive(Debug, Clone, PartialEq)]
pub struct EmbedResponse {
    /// One vector per input.
    pub vectors: Vec<Vec<f32>>,
    /// Input tokens billed (or counted, for self-hosted models).
    pub input_tokens: u64,
}

/// One message of a conversation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    /// Text.
    pub content: String,
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDef {
    /// Name.
    pub name: String,
    /// Description.
    pub description: String,
    /// JSON Schema of its input.
    pub input_schema: serde_json::Value,
}

/// A tool call the model made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Call id.
    pub id: String,
    /// Tool.
    pub name: String,
    /// Arguments.
    pub input: serde_json::Value,
}

/// A chat request.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRequest {
    /// System prompt.
    pub system: String,
    /// Conversation.
    pub messages: Vec<Message>,
    /// Tools offered.
    pub tools: Vec<ToolDef>,
    /// Output limit.
    pub max_tokens: u32,
}

/// A chat answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChatResponse {
    /// Text.
    pub text: String,
    /// Tool calls.
    pub tool_calls: Vec<ToolCall>,
    /// Input tokens billed.
    pub input_tokens: u64,
    /// Of which served from the provider's prompt cache (NFR-094).
    pub cache_read_tokens: u64,
    /// Output tokens.
    pub output_tokens: u64,
    /// Why it stopped.
    pub stop_reason: String,
}

/// Why a model call failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelError {
    /// The gateway refused it (policy, approval, missing key, redaction).
    Refused(String),
    /// The provider answered with an error, or something unparseable.
    Provider(String),
    /// The provider could not be reached.
    Transport(String),
    /// Too many requests: retry after this many milliseconds.
    RateLimited(u64),
}

impl std::fmt::Display for ModelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ModelError::Refused(e) => write!(f, "refused: {e}"),
            ModelError::Provider(e) => write!(f, "provider: {e}"),
            ModelError::Transport(e) => write!(f, "transport: {e}"),
            ModelError::RateLimited(ms) => write!(f, "rate limited; retry after {ms} ms"),
        }
    }
}

impl std::error::Error for ModelError {}

/// An embedding model.
pub trait EmbeddingProvider: Send + Sync {
    /// What it is.
    fn info(&self) -> &ModelInfo;
    /// Embeds texts. `key` is the provider key the gateway holds, `None` for self-hosted models.
    fn embed(&self, req: &EmbedRequest, key: Option<&str>) -> Result<EmbedResponse, ModelError>;
}

/// A tool-calling language model.
pub trait ChatProvider: Send + Sync {
    /// What it is.
    fn info(&self) -> &ModelInfo;
    /// One turn.
    fn complete(&self, req: &ChatRequest, key: Option<&str>) -> Result<ChatResponse, ModelError>;
}

/// A reranker.
pub trait Reranker: Send + Sync {
    /// What it is.
    fn info(&self) -> &ModelInfo;
    /// A score per document, in input order (higher is more relevant).
    fn rerank(&self, query: &str, documents: &[String], key: Option<&str>) -> Result<Vec<f32>, ModelError>;
    /// Whether the provider bills per token (`usd_per_mtok_in` is then a price per million tokens)
    /// rather than per call (`usd_per_mtok_in` is then the price of one call, as for a million tokens).
    fn priced_per_token(&self) -> bool {
        false
    }
    /// [`Reranker::rerank`], with the tokens billed when the provider reports them.
    fn rerank_metered(
        &self,
        query: &str,
        documents: &[String],
        key: Option<&str>,
    ) -> Result<(Vec<f32>, Option<u64>), ModelError> {
        Ok((self.rerank(query, documents, key)?, None))
    }
}

/// Normalises a vector to unit length (cosine models).
pub fn normalise(v: &mut [f32]) {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}
