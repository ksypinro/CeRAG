//! Trace context: W3C `traceparent` parsing and propagation.
//!
//! Requests can arrive with a `traceparent` (for example in MCP `_meta`, revision 2026-07-28). The
//! request's root span continues that trace, so client and server spans join up. Every tool result
//! carries the current trace ID ([`current_trace_id`]) so a user can quote it in a bug report.

use opentelemetry::propagation::TextMapPropagator;
use opentelemetry::trace::TraceContextExt;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use std::collections::HashMap;
use std::fmt;
use tracing_opentelemetry::OpenTelemetrySpanExt;

/// A parsed W3C `traceparent` header (version 00).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TraceParent {
    /// 16-byte trace ID.
    pub trace_id: [u8; 16],
    /// 8-byte parent span ID.
    pub span_id: [u8; 8],
    /// Whether the caller sampled this trace.
    pub sampled: bool,
}

/// Why a `traceparent` was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceParentError(pub String);

impl fmt::Display for TraceParentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid traceparent: {}", self.0)
    }
}

impl std::error::Error for TraceParentError {}

fn hex<const N: usize>(s: &str) -> Option<[u8; N]> {
    if s.len() != N * 2
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut out = [0u8; N];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

impl TraceParent {
    /// Parses `00-<32 hex>-<16 hex>-<2 hex>`. All-zero IDs and other versions are rejected.
    pub fn parse(s: &str) -> Result<Self, TraceParentError> {
        let parts: Vec<&str> = s.trim().split('-').collect();
        let [version, trace, span, flags] = parts.as_slice() else {
            return Err(TraceParentError("expected four dash-separated fields".into()));
        };
        if *version != "00" {
            return Err(TraceParentError(format!("unsupported version {version}")));
        }
        let trace_id = hex::<16>(trace).ok_or_else(|| TraceParentError("bad trace ID".into()))?;
        let span_id = hex::<8>(span).ok_or_else(|| TraceParentError("bad parent ID".into()))?;
        let flags = hex::<1>(flags).ok_or_else(|| TraceParentError("bad flags".into()))?;
        if trace_id == [0; 16] || span_id == [0; 8] {
            return Err(TraceParentError("all-zero IDs are invalid".into()));
        }
        Ok(Self {
            trace_id,
            span_id,
            sampled: flags[0] & 1 == 1,
        })
    }

    /// The trace ID as 32 lowercase hex characters.
    pub fn trace_id_hex(&self) -> String {
        self.trace_id.iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl fmt::Display for TraceParent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let span: String = self.span_id.iter().map(|b| format!("{b:02x}")).collect();
        write!(
            f,
            "00-{}-{span}-{:02x}",
            self.trace_id_hex(),
            u8::from(self.sampled)
        )
    }
}

/// Makes `span` continue the trace in `traceparent`. Invalid headers are ignored (a new trace starts),
/// and the error is returned so the caller can log it.
pub fn continue_trace(span: &tracing::Span, traceparent: &str) -> Result<(), TraceParentError> {
    TraceParent::parse(traceparent)?;
    let carrier: HashMap<String, String> =
        HashMap::from([("traceparent".to_string(), traceparent.to_string())]);
    let cx = TraceContextPropagator::new().extract(&carrier);
    let _ = span.set_parent(cx);
    Ok(())
}

/// The trace ID of the current span, or `None` when tracing is not initialised.
pub fn current_trace_id() -> Option<String> {
    let cx = tracing::Span::current().context();
    let sc = cx.span().span_context().clone();
    sc.is_valid().then(|| sc.trace_id().to_string())
}

/// The span ID of the current span, or `None` when tracing is not initialised.
pub fn current_span_id() -> Option<String> {
    let cx = tracing::Span::current().context();
    let sc = cx.span().span_context().clone();
    sc.is_valid().then(|| sc.span_id().to_string())
}

/// A `traceparent` for the current span, to pass to downstream calls.
pub fn current_traceparent() -> Option<String> {
    let cx = tracing::Span::current().context();
    let sc = cx.span().span_context().clone();
    sc.is_valid().then(|| {
        format!(
            "00-{}-{}-{:02x}",
            sc.trace_id(),
            sc.span_id(),
            sc.trace_flags().to_u8()
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_round_trip() {
        let s = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";
        let tp = TraceParent::parse(s).unwrap();
        assert!(tp.sampled);
        assert_eq!(tp.trace_id_hex(), "4bf92f3577b34da6a3ce929d0e0e4736");
        assert_eq!(tp.to_string(), s);
    }

    #[test]
    fn rejects_malformed_headers() {
        for bad in [
            "",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7",
            "01-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
            "00-00000000000000000000000000000000-00f067aa0ba902b7-01",
            "00-4BF92F3577B34DA6A3CE929D0E0E4736-00f067aa0ba902b7-01",
            "00-4bf92f3577b34da6a3ce929d0e0e473-00f067aa0ba902b7-01",
        ] {
            assert!(TraceParent::parse(bad).is_err(), "{bad}");
        }
    }
}
