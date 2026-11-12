//! Span helpers and the adapter to external conventions.
//!
//! Code across CERAG creates spans only through these functions. Span names and attribute keys
//! follow the OpenTelemetry GenAI and MCP conventions, which are still marked "development" and may
//! be renamed (NFR-090). All convention-specific names live in this module, so a rename is a change
//! here and nowhere else. Internal attributes use the stable `cerag.` prefix.
//!
//! Naming rules:
//!
//! - External operations use the convention's span name: `invoke_agent`, `execute_tool <tool>`,
//!   `chat <model>`, `embeddings <model>`, and the MCP method name for protocol calls.
//! - Internal operations are named `cerag.<component>.<operation>`, for example
//!   `cerag.index.publish` or `cerag.retrieval.lexical`.
//! - Attributes carry identifiers, counts, sizes and durations. Never source code, prompts, file
//!   contents or secrets (see `docs/telemetry.md`).

use tracing::{Span, info_span};

/// The root span of one request from a client (a tool call, a CLI command, a run).
pub fn request(operation: &str, tenant: Option<&str>, repo: Option<&str>) -> Span {
    info_span!(
        "cerag.request",
        otel.name = %format!("cerag.request {operation}"),
        cerag.operation = %operation,
        cerag.tenant = tenant.unwrap_or(""),
        cerag.repo = repo.unwrap_or(""),
    )
}

/// An agent run (GenAI `invoke_agent`).
pub fn invoke_agent(agent: &str, run_id: &str) -> Span {
    info_span!(
        "cerag.agent",
        otel.name = %format!("invoke_agent {agent}"),
        gen_ai.operation.name = "invoke_agent",
        gen_ai.agent.name = %agent,
        cerag.run_id = %run_id,
    )
}

/// One tool call (GenAI `execute_tool`).
pub fn execute_tool(tool: &str, call_id: &str) -> Span {
    info_span!(
        "cerag.tool",
        otel.name = %format!("execute_tool {tool}"),
        gen_ai.operation.name = "execute_tool",
        gen_ai.tool.name = %tool,
        gen_ai.tool.call.id = %call_id,
        cerag.result_bytes = tracing::field::Empty,
        cerag.result_tokens = tracing::field::Empty,
        cerag.ok = tracing::field::Empty,
    )
}

/// One model call (GenAI `chat`).
pub fn chat(provider: &str, model: &str) -> Span {
    info_span!(
        "cerag.model",
        otel.name = %format!("chat {model}"),
        gen_ai.operation.name = "chat",
        gen_ai.provider.name = %provider,
        gen_ai.request.model = %model,
        gen_ai.usage.input_tokens = tracing::field::Empty,
        gen_ai.usage.output_tokens = tracing::field::Empty,
    )
}

/// One embedding call (GenAI `embeddings`).
pub fn embeddings(provider: &str, model: &str, inputs: usize) -> Span {
    info_span!(
        "cerag.embed",
        otel.name = %format!("embeddings {model}"),
        gen_ai.operation.name = "embeddings",
        gen_ai.provider.name = %provider,
        gen_ai.request.model = %model,
        cerag.inputs = inputs,
        gen_ai.usage.input_tokens = tracing::field::Empty,
    )
}

/// An MCP request handled by the server (MCP conventions use the method name).
pub fn mcp_server(method: &str, tool: Option<&str>) -> Span {
    info_span!(
        "cerag.mcp",
        otel.name = %match tool { Some(t) => format!("{method} {t}"), None => method.to_string() },
        otel.kind = "server",
        mcp.method.name = %method,
        gen_ai.tool.name = tool.unwrap_or(""),
    )
}

/// An internal operation, named `cerag.<component>.<operation>`.
pub fn internal(component: &str, operation: &str) -> Span {
    info_span!("cerag.internal", otel.name = %format!("cerag.{component}.{operation}"), cerag.component = %component)
}

/// Records token usage on a `chat` or `embeddings` span.
pub fn record_usage(span: &Span, input_tokens: u64, output_tokens: Option<u64>) {
    span.record("gen_ai.usage.input_tokens", input_tokens);
    if let Some(o) = output_tokens {
        span.record("gen_ai.usage.output_tokens", o);
    }
}

/// Records the outcome of a tool call on an `execute_tool` span.
pub fn record_tool_result(span: &Span, ok: bool, result_bytes: u64, result_tokens: u64) {
    span.record("cerag.ok", ok);
    span.record("cerag.result_bytes", result_bytes);
    span.record("cerag.result_tokens", result_tokens);
}
