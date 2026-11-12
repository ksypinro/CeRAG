//! Stable internal events.
//!
//! These are CERAG's own event types. Their field names do not change when external conventions do;
//! [`crate::spans`] maps them to convention names. Every event carries identifiers, counts and
//! durations only.

use serde::{Deserialize, Serialize};

/// Outcome of a verification gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GateStatus {
    /// The gate passed.
    Pass,
    /// The gate failed and blocks the change.
    Block,
    /// The gate failed with a warning.
    Warn,
    /// The gate could not run.
    Skipped,
}

/// An internal event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// A tool returned a result to a client.
    ToolCalled {
        /// Tool name.
        tool: String,
        /// Whether it succeeded.
        ok: bool,
        /// Wall time in milliseconds.
        duration_ms: u64,
        /// Size of the result in bytes.
        result_bytes: u64,
        /// Estimated tokens of the result.
        result_tokens: u64,
    },
    /// A retriever answered a query.
    RetrieverQueried {
        /// Retriever kind, for example `lexical` or `symbol`.
        retriever: String,
        /// Candidates returned before fusion.
        candidates: u32,
        /// Wall time in milliseconds.
        duration_ms: u64,
    },
    /// A model was called through the model gateway.
    ModelCalled {
        /// Provider identifier.
        provider: String,
        /// Model identifier.
        model: String,
        /// Input tokens.
        input_tokens: u64,
        /// Output tokens.
        output_tokens: u64,
        /// Wall time in milliseconds.
        duration_ms: u64,
    },
    /// A command ran in a sandbox.
    SandboxExec {
        /// Sandbox driver, for example `bwrap` or `firecracker`.
        driver: String,
        /// Exit code.
        exit_code: i32,
        /// Wall time in milliseconds.
        duration_ms: u64,
    },
    /// A verification gate finished.
    GateFinished {
        /// Gate identifier, for example `G4`.
        gate: String,
        /// Outcome.
        status: GateStatus,
        /// Wall time in milliseconds.
        duration_ms: u64,
    },
    /// A generation was published.
    GenerationPublished {
        /// Repository identifier.
        repo: String,
        /// Generation identifier.
        generation: String,
        /// Files in the generation.
        files: u64,
        /// Seconds from push to publication, when known.
        lag_s: Option<u64>,
    },
}

impl Event {
    /// Stable event name.
    pub fn name(&self) -> &'static str {
        match self {
            Event::ToolCalled { .. } => "tool_called",
            Event::RetrieverQueried { .. } => "retriever_queried",
            Event::ModelCalled { .. } => "model_called",
            Event::SandboxExec { .. } => "sandbox_exec",
            Event::GateFinished { .. } => "gate_finished",
            Event::GenerationPublished { .. } => "generation_published",
        }
    }
}

/// Emits an event on the current span. The whole event is attached as one JSON field, so log and
/// trace backends receive the same stable shape.
pub fn emit(event: &Event) {
    let json = serde_json::to_string(event).unwrap_or_default();
    tracing::info!(cerag.event = event.name(), cerag.payload = %json, "{}", event.name());
}
