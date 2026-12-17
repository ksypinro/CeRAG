//! OpenAI-compatible APIs (`/v1/embeddings`, `/v1/chat/completions`): OpenAI itself and the many
//! servers that speak its protocol. Bearer authentication.

use crate::http::{Endpoint, u64_at, vector};
use crate::{
    ChatProvider, ChatRequest, ChatResponse, EmbedRequest, EmbedResponse, EmbeddingProvider, ModelError,
    ModelInfo, ToolCall,
};
use serde_json::{Value, json};

/// An OpenAI-compatible model.
#[derive(Debug, Clone)]
pub struct OpenAi {
    endpoint: Endpoint,
    info: ModelInfo,
    bearer_required: bool,
    reasoning_off: bool,
}

impl OpenAi {
    /// A model at an endpoint.
    pub fn new(endpoint: Endpoint, info: ModelInfo) -> Self {
        Self {
            endpoint,
            info,
            bearer_required: true,
            reasoning_off: false,
        }
    }

    /// Ask the provider not to spend output tokens on hidden reasoning (OpenRouter's
    /// `reasoning.enabled = false`), for short, formatted replies (BP-53).
    pub fn without_reasoning(mut self) -> Self {
        self.reasoning_off = true;
        self
    }

    /// A self-hosted model on a loopback listener. Local requests do not carry provider secrets.
    pub fn loopback(base: &str, timeout: std::time::Duration, info: ModelInfo) -> Result<Self, ModelError> {
        let url =
            reqwest::Url::parse(base).map_err(|_| ModelError::Refused("invalid local model URL".into()))?;
        if info.data_class != crate::DataClass::SelfHosted
            || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(ModelError::Refused(
                "local model requires a self-hosted loopback endpoint".into(),
            ));
        }
        Ok(Self {
            endpoint: Endpoint::direct(url.as_str(), timeout)?,
            info,
            bearer_required: false,
            reasoning_off: false,
        })
    }

    fn auth(&self, key: Option<&str>) -> Result<Vec<(&'static str, String)>, ModelError> {
        if !self.bearer_required {
            return Ok(Vec::new());
        }
        let key = key.ok_or_else(|| ModelError::Refused("no key for this provider".into()))?;
        Ok(vec![("authorization", format!("Bearer {key}"))])
    }
}

impl EmbeddingProvider for OpenAi {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn embed(&self, req: &EmbedRequest, key: Option<&str>) -> Result<EmbedResponse, ModelError> {
        // Models trained with an instruction prefix (bge, qwen3-embedding) get it here.
        let prefix = match req.input_type {
            crate::InputType::Query => self.info.query_instruction.as_deref(),
            crate::InputType::Document => self.info.document_instruction.as_deref(),
        };
        let inputs: Vec<String> = match prefix {
            Some(p) => req.inputs.iter().map(|t| format!("{p}{t}")).collect(),
            None => req.inputs.clone(),
        };
        let mut body = json!({"model": self.info.id, "input": inputs, "encoding_format": "float"});
        if let Some(d) = req.dimensions {
            body["dimensions"] = json!(d);
        }
        let v = self.endpoint.post("/v1/embeddings", &self.auth(key)?, &body)?;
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
            return Err(ModelError::Provider(format!(
                "{} vectors for {} inputs",
                vectors.len(),
                req.inputs.len()
            )));
        }
        Ok(EmbedResponse {
            vectors,
            input_tokens: u64_at(&v, &["usage", "prompt_tokens"]),
        })
    }
}

impl ChatProvider for OpenAi {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn complete(&self, req: &ChatRequest, key: Option<&str>) -> Result<ChatResponse, ModelError> {
        let mut messages = vec![json!({"role": "system", "content": req.system})];
        messages.extend(
            req.messages
                .iter()
                .map(|m| json!({"role": m.role, "content": m.content})),
        );
        let mut body = json!({"model": self.info.id, "messages": messages, "max_tokens": req.max_tokens});
        if self.reasoning_off {
            body["reasoning"] = json!({"enabled": false});
        }
        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({"type": "function", "function": {
                "name": t.name, "description": t.description, "parameters": t.input_schema}}))
                    .collect::<Vec<_>>()
            );
        }
        let v = self
            .endpoint
            .post("/v1/chat/completions", &self.auth(key)?, &body)?;
        let choice = &v["choices"][0];
        let msg = &choice["message"];
        let tool_calls = msg["tool_calls"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| ToolCall {
                id: c["id"].as_str().unwrap_or_default().to_string(),
                name: c["function"]["name"].as_str().unwrap_or_default().to_string(),
                input: c["function"]["arguments"]
                    .as_str()
                    .and_then(|a| serde_json::from_str(a).ok())
                    .unwrap_or(Value::Null),
            })
            .collect();
        Ok(ChatResponse {
            text: msg["content"].as_str().unwrap_or_default().to_string(),
            tool_calls,
            input_tokens: u64_at(&v, &["usage", "prompt_tokens"]),
            cache_read_tokens: u64_at(&v, &["usage", "prompt_tokens_details", "cached_tokens"]),
            output_tokens: u64_at(&v, &["usage", "completion_tokens"]),
            stop_reason: choice["finish_reason"].as_str().unwrap_or_default().to_string(),
        })
    }
}
