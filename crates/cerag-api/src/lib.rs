//! The operation API (BP-11, TOOL-023): one entry point for every read operation, with the same
//! schemas whichever transport carries the call.
//!
//! The MCP server (`cerag-mcp`) and the CLI (`cerag-cli`) are transports over [`Api`]. HTTP and gRPC
//! transports arrive with the server (BP-22). A call returns both the structured envelope and its compact
//! text rendering (TOOL-011), and runs inside an `execute_tool` span that continues the caller's trace
//! (INC-095).

use cerag_tools::{CallContext, Engine, Envelope, Profile, ToolError, render, tools};
use serde_json::Value;

/// The outcome of one call.
#[derive(Debug, Clone)]
pub struct Response {
    /// The envelope, or the error, as JSON.
    pub structured: Value,
    /// Compact text rendering of the same data.
    pub text: String,
    /// The call failed (a tool execution error, TOOL-046).
    pub is_error: bool,
    /// Stable CLI exit code: 0 results, 1 no results, 2 invalid parameters, 3 not found, 4 index
    /// unavailable or not fresh, 5 internal error.
    pub exit_code: u8,
    /// Citations of the results, for resource links (TOOL-043).
    pub citations: Vec<String>,
}

/// The API over one engine and profile.
#[derive(Debug)]
pub struct Api {
    /// The engine.
    pub engine: Engine,
    /// The profile served (TOOL-047).
    pub profile: Profile,
}

impl Api {
    /// An API serving `profile`.
    pub fn new(engine: Engine, profile: Profile) -> Self {
        Self { engine, profile }
    }

    /// Tool definitions of the profile, in their fixed order.
    pub fn definitions(&self) -> Vec<tools::ToolDef> {
        tools::definitions(self.profile)
    }

    /// Runs one operation. `traceparent` continues the caller's trace.
    pub fn call(&self, name: &str, args: &Value, ctx: &CallContext, traceparent: Option<&str>) -> Response {
        let op = tools::operation(name);
        let span = cerag_telemetry::spans::execute_tool(op, "");
        if let Some(tp) = traceparent
            && let Err(e) = cerag_telemetry::context::continue_trace(&span, tp)
        {
            tracing::debug!(error = %e.0, "ignoring invalid traceparent");
        }
        let _enter = span.enter();
        let mut ctx = ctx.clone();
        if ctx.trace_id.is_none() {
            ctx.trace_id = traceparent.and_then(|tp| {
                cerag_telemetry::context::TraceParent::parse(tp)
                    .ok()
                    .map(|t| t.trace_id_hex())
            });
        }
        let response = match cerag_tools::call(&self.engine, self.profile, name, args, &ctx) {
            Ok(env) => ok(env),
            Err(e) => err(e),
        };
        cerag_telemetry::spans::record_tool_result(
            &span,
            !response.is_error,
            response.text.len() as u64,
            response.structured["tokens"].as_u64().unwrap_or(0),
        );
        response
    }
}

fn ok(env: Envelope) -> Response {
    let text = render::envelope(&env);
    let citations = env.results.iter().map(|i| i.citation.clone()).collect();
    let exit_code = u8::from(env.results.is_empty());
    Response {
        structured: serde_json::to_value(&env).unwrap_or_default(),
        text,
        is_error: false,
        exit_code,
        citations,
    }
}

fn err(e: ToolError) -> Response {
    Response {
        text: render::error(&e),
        exit_code: e.code.exit_code(),
        structured: serde_json::to_value(&e).unwrap_or_default(),
        is_error: true,
        citations: Vec::new(),
    }
}
