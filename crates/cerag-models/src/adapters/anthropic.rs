//! Anthropic's Messages API (`/v1/messages`): tool use, prompt-cache accounting. Authentication by
//! `x-api-key`.

use crate::http::{Endpoint, u64_at};
use crate::{ChatProvider, ChatRequest, ChatResponse, ModelError, ModelInfo, ToolCall};
use serde_json::json;

/// The API version header sent.
pub const API_VERSION: &str = "2023-06-01";

/// An Anthropic model.
#[derive(Debug, Clone)]
pub struct Anthropic {
    endpoint: Endpoint,
    info: ModelInfo,
}

impl Anthropic {
    /// A model at an endpoint.
    pub fn new(endpoint: Endpoint, info: ModelInfo) -> Self {
        Self { endpoint, info }
    }
}

impl ChatProvider for Anthropic {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn complete(&self, req: &ChatRequest, key: Option<&str>) -> Result<ChatResponse, ModelError> {
        let key = key.ok_or_else(|| ModelError::Refused("no key for this provider".into()))?;
        let mut body = json!({
            "model": self.info.id, "max_tokens": req.max_tokens, "system": req.system,
            "messages": req.messages.iter().map(|m| json!({"role": m.role, "content": m.content})).collect::<Vec<_>>(),
        });
        if !req.tools.is_empty() {
            body["tools"] = json!(
                req.tools
                    .iter()
                    .map(|t| json!({"name": t.name, "description": t.description,
                "input_schema": t.input_schema}))
                    .collect::<Vec<_>>()
            );
        }
        let v = self.endpoint.post(
            "/v1/messages",
            &[
                ("x-api-key", key.to_string()),
                ("anthropic-version", API_VERSION.to_string()),
            ],
            &body,
        )?;
        let mut out = ChatResponse {
            stop_reason: v["stop_reason"].as_str().unwrap_or_default().to_string(),
            output_tokens: u64_at(&v, &["usage", "output_tokens"]),
            cache_read_tokens: u64_at(&v, &["usage", "cache_read_input_tokens"]),
            ..Default::default()
        };
        // Input tokens billed: uncached, cache reads and cache writes.
        out.input_tokens = u64_at(&v, &["usage", "input_tokens"])
            + out.cache_read_tokens
            + u64_at(&v, &["usage", "cache_creation_input_tokens"]);
        for b in v["content"].as_array().into_iter().flatten() {
            match b["type"].as_str() {
                Some("text") => out.text.push_str(b["text"].as_str().unwrap_or_default()),
                Some("tool_use") => out.tool_calls.push(ToolCall {
                    id: b["id"].as_str().unwrap_or_default().to_string(),
                    name: b["name"].as_str().unwrap_or_default().to_string(),
                    input: b["input"].clone(),
                }),
                _ => {}
            }
        }
        Ok(out)
    }
}
