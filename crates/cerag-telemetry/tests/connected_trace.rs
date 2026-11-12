//! A sample request produces one connected trace that continues the caller's trace context.

use cerag_telemetry::{
    Attribution, CostKind, CostMeter, Event, PriceRef, continue_trace, current_trace_id, emit, spans,
};
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_sdk::trace::{InMemorySpanExporterBuilder, SdkTracerProvider};
use tracing_subscriber::layer::SubscriberExt;

const PARENT: &str = "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01";

#[test]
fn sample_request_is_one_connected_trace() {
    let exporter = InMemorySpanExporterBuilder::new().build();
    let provider = SdkTracerProvider::builder()
        .with_simple_exporter(exporter.clone())
        .build();
    let subscriber = tracing_subscriber::registry()
        .with(tracing_opentelemetry::layer().with_tracer(provider.tracer("test")));

    let meter = CostMeter::new();
    let reported_trace_id = tracing::subscriber::with_default(subscriber, || {
        let root = spans::mcp_server("tools/call", Some("search"));
        continue_trace(&root, PARENT).unwrap();
        let _r = root.enter();
        let id = current_trace_id();
        {
            let tool = spans::execute_tool("search", "call-1");
            let _t = tool.enter();
            {
                let model = spans::chat("anthropic", "model-x");
                let _m = model.enter();
                spans::record_usage(&model, 1200, Some(80));
                meter.record_cost(
                    CostKind::ModelInputTokens,
                    1200.0,
                    &PriceRef::known("p", 3e-6),
                    &Attribution {
                        tenant: "acme".into(),
                        ..Default::default()
                    },
                );
            }
            emit(&Event::ToolCalled {
                tool: "search".into(),
                ok: true,
                duration_ms: 12,
                result_bytes: 900,
                result_tokens: 210,
            });
            spans::record_tool_result(&tool, true, 900, 210);
        }
        id
    });
    provider.force_flush().unwrap();

    assert_eq!(
        reported_trace_id.as_deref(),
        Some("4bf92f3577b34da6a3ce929d0e0e4736")
    );
    let spans = exporter.get_finished_spans().unwrap();
    let names: Vec<String> = spans.iter().map(|s| s.name.to_string()).collect();
    assert_eq!(
        names,
        ["chat model-x", "execute_tool search", "tools/call search"],
        "{names:?}"
    );
    for s in &spans {
        assert_eq!(
            s.span_context.trace_id().to_string(),
            "4bf92f3577b34da6a3ce929d0e0e4736",
            "{}",
            s.name
        );
    }
    let by_name = |n: &str| spans.iter().find(|s| s.name == n).unwrap();
    let (chat, tool, root) = (
        by_name("chat model-x"),
        by_name("execute_tool search"),
        by_name("tools/call search"),
    );
    assert_eq!(chat.parent_span_id, tool.span_context.span_id());
    assert_eq!(tool.parent_span_id, root.span_context.span_id());
    assert_eq!(
        root.parent_span_id.to_string(),
        "00f067aa0ba902b7",
        "root continues the caller's span"
    );

    let attr = |s: &opentelemetry_sdk::trace::SpanData, k: &str| {
        s.attributes
            .iter()
            .find(|kv| kv.key.as_str() == k)
            .map(|kv| kv.value.to_string())
    };
    assert_eq!(attr(chat, "gen_ai.usage.input_tokens").as_deref(), Some("1200"));
    assert_eq!(attr(tool, "gen_ai.tool.name").as_deref(), Some("search"));
    assert_eq!(attr(root, "mcp.method.name").as_deref(), Some("tools/call"));
    let events: Vec<&str> = tool.events.iter().map(|e| e.name.as_ref()).collect();
    assert!(events.iter().any(|e| e.contains("tool_called")), "{events:?}");
    assert_eq!(meter.records().len(), 1);
}
