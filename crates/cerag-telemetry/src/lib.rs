//! Tracing, internal events and the cost meter (BP-05).
//!
//! - [`init`]: one global subscriber with an OpenTelemetry layer, optional OTLP export and optional
//!   logs.
//! - [`spans`]: the only way CERAG creates spans; maps to the GenAI and MCP conventions in one place.
//! - [`events`]: stable internal event types.
//! - [`context`]: W3C trace context in and out; the trace ID for tool results.
//! - [`cost`]: the cost meter with attribution by tenant, repository, task class and task.
//! - [`redaction`]: the lint that keeps content out of logs and spans.
//! - [`recorder`], [`metrics`], [`span_file`]: the flight recorder (BP-57): structured events, decision
//!   records, cassettes, counters and histograms, and spans written to a run bundle.
//! - [`slo`]: objectives, burn-rate alerts, Prometheus rules and Grafana dashboards (BP-27).
//! - [`explain`]: per-query explanation records kept for a configurable period (BP-27).
//! - [`showback`]: the cost ledger, showback, budgets and invoice reconciliation (BP-27).
//!
//! See `docs/telemetry.md` for the conventions.

pub mod context;
pub mod cost;
pub mod events;
pub mod explain;
pub mod init;
pub mod metrics;
pub mod recorder;
pub mod redaction;
pub mod showback;
pub mod slo;
pub mod span_file;
pub mod spans;

pub use context::{continue_trace, current_span_id, current_trace_id, current_traceparent};
pub use cost::{Attribution, CostKind, CostMeter, GroupBy, PriceRef};
pub use events::{Event, emit};
pub use init::{LogFormat, TelemetryConfig, TelemetryGuard, init};
