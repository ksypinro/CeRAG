//! The operation API (BP-11, TOOL-023): one entry point for every read operation, with the same
//! schemas whichever transport carries the call.
//!
//! The MCP server (`cerag-mcp`) and the CLI (`cerag-cli`) are transports over [`Api`]. HTTP and gRPC
//! transports arrive with the server (BP-22). A call returns both the structured envelope and its compact
//! text rendering (TOOL-011), and runs inside an `execute_tool` span that continues the caller's trace
//! (INC-095).
//!
//! [`Operations`] is what a transport needs. [`Api`] implements it over an engine in this process; the
//! local daemon's client implements it by forwarding to the shared daemon (BP-12), so `cerag mcp`
//! started by each agent serves one shared index.

use cerag_tools::{CallContext, Engine, Envelope, Profile, ToolError, render, tools};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// What a transport serves: the tool definitions and a way to run one.
pub trait Operations: Send + Sync {
    /// Tool definitions, in their fixed order.
    fn definitions(&self) -> Vec<tools::ToolDef>;
    /// Runs one operation. `traceparent` continues the caller's trace.
    fn call(&self, name: &str, args: &Value, ctx: &CallContext, traceparent: Option<&str>) -> Response;
}

/// The outcome of one call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
#[derive(Debug, Clone)]
pub struct Api {
    /// The engine, shareable between APIs of different profiles.
    pub engine: Arc<Engine>,
    /// The profile served (TOOL-047).
    pub profile: Profile,
}

impl Api {
    /// An API serving `profile`.
    pub fn new(engine: Engine, profile: Profile) -> Self {
        Self::shared(Arc::new(engine), profile)
    }

    /// An API over an engine that other APIs also use.
    pub fn shared(engine: Arc<Engine>, profile: Profile) -> Self {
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

impl Operations for Api {
    fn definitions(&self) -> Vec<tools::ToolDef> {
        Api::definitions(self)
    }

    fn call(&self, name: &str, args: &Value, ctx: &CallContext, traceparent: Option<&str>) -> Response {
        Api::call(self, name, args, ctx, traceparent)
    }
}

/// An error response for failures outside the tools, such as an unreachable daemon.
pub fn internal_error(message: &str) -> Response {
    err(ToolError::new(
        cerag_tools::envelope::ErrorCode::Internal,
        message,
    ))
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

/// The read profile plus the `write` profile (TOOL-022): served only when asked for explicitly
/// (`cerag mcp --write`), never implicitly. Write calls go to one [`cerag_write::Session`], one at
/// a time.
pub struct WithWrite<O: Operations> {
    read: O,
    write: std::sync::Mutex<cerag_write::Session>,
}

impl<O: Operations> std::fmt::Debug for WithWrite<O> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WithWrite").finish_non_exhaustive()
    }
}

impl<O: Operations> WithWrite<O> {
    /// Read operations from `read`, write operations from `session`.
    pub fn new(read: O, session: cerag_write::Session) -> Self {
        Self {
            read,
            write: std::sync::Mutex::new(session),
        }
    }
}

/// The write profile's tool names.
pub fn write_tools() -> Vec<&'static str> {
    cerag_write::definitions().iter().map(|d| d.name).collect()
}

impl<O: Operations> Operations for WithWrite<O> {
    fn definitions(&self) -> Vec<tools::ToolDef> {
        let mut d = self.read.definitions();
        d.extend(cerag_write::definitions().into_iter().map(|w| tools::ToolDef {
            name: w.name,
            title: w.title,
            description: w.description,
            input: w.input,
            core: false,
        }));
        d
    }

    fn call(&self, name: &str, args: &Value, ctx: &CallContext, traceparent: Option<&str>) -> Response {
        let op = tools::operation(name);
        if !write_tools().contains(&op) {
            return self.read.call(name, args, ctx, traceparent);
        }
        let span = cerag_telemetry::spans::execute_tool(op, "");
        let _enter = span.enter();
        let mut session = match self.write.lock() {
            Ok(s) => s,
            Err(p) => p.into_inner(),
        };
        match session.call(op, args) {
            Ok(v) => Response {
                text: serde_json::to_string_pretty(&v).unwrap_or_default(),
                structured: v,
                is_error: false,
                exit_code: 0,
                citations: Vec::new(),
            },
            Err(f) => {
                let code = match f.code {
                    "invalid_params" | "edit_rejected" => cerag_tools::envelope::ErrorCode::InvalidParams,
                    "not_found" => cerag_tools::envelope::ErrorCode::NotFound,
                    "refused" => cerag_tools::envelope::ErrorCode::Unavailable,
                    _ => cerag_tools::envelope::ErrorCode::Internal,
                };
                // An edit error's message already carries the region's current content.
                err(ToolError::new(code, &f.message))
            }
        }
    }
}
