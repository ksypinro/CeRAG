//! Writes finished spans to the run bundle as `spans.jsonl` (BP-57).
//!
//! One JSON object per span, shaped like an OpenTelemetry span: trace ID, span ID, parent, name, start
//! and end, attributes and status. Attributes are identifiers, counts and durations only, as the
//! redaction lint guarantees for every span CERAG creates.

use crate::recorder;
use opentelemetry::trace::Status;
use opentelemetry_sdk::error::OTelSdkResult;
use opentelemetry_sdk::trace::{SpanData, SpanExporter};
use serde_json::{Map, Value, json};
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

/// Appends spans to `spans.jsonl` in the recorder's bundle directory. Without a bundle it does nothing.
#[derive(Debug, Default)]
pub struct BundleSpanExporter;

fn unix_ms(t: SystemTime) -> f64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

fn attribute(v: &opentelemetry::Value) -> Value {
    match v {
        opentelemetry::Value::Bool(b) => json!(b),
        opentelemetry::Value::I64(i) => json!(i),
        opentelemetry::Value::F64(f) => json!(f),
        other => json!(other.as_str()),
    }
}

/// One span as a JSON line.
pub fn span_json(s: &SpanData) -> Value {
    let attributes: Map<String, Value> = s
        .attributes
        .iter()
        .map(|kv| (kv.key.to_string(), attribute(&kv.value)))
        .collect();
    let parent = s.parent_span_id.to_string();
    let status = match &s.status {
        Status::Unset => "unset",
        Status::Ok => "ok",
        Status::Error { .. } => "error",
    };
    json!({
        "trace_id": s.span_context.trace_id().to_string(),
        "span_id": s.span_context.span_id().to_string(),
        "parent_span_id": if parent == "0000000000000000" { Value::Null } else { json!(parent) },
        "name": s.name,
        "start_ms": unix_ms(s.start_time),
        "end_ms": unix_ms(s.end_time),
        "pid": std::process::id(),
        "status": status,
        "attributes": attributes,
    })
}

impl SpanExporter for BundleSpanExporter {
    async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
        let Some(dir) = recorder::global().dir() else {
            return Ok(());
        };
        let mut body = String::new();
        for s in &batch {
            body.push_str(&span_json(s).to_string());
            body.push('\n');
        }
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("spans.jsonl"))
        {
            let _ = f.write_all(body.as_bytes());
        }
        Ok(())
    }
}
