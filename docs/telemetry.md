# Telemetry conventions

Implements NFR-040, NFR-042 and NFR-090 (BP-05). Code: `crates/cerag-telemetry`.

## What goes into logs and spans

| Allowed | Never |
|---|---|
| Identifiers: tenant, repository, generation, run, task, tool call, trace | Source code, file contents, snippets |
| Counts and sizes: tokens, bytes, candidates, files | Prompts and model answers |
| Durations, statuses, exit codes, gate results | Diffs and patches |
| Model and provider names, tool names, method names | Secrets, tokens, passwords |

Content goes only to the trace store, under the data-governance policy and with redaction (BP-07). The
redaction lint (`tests/redaction_lint.rs`) scans every `tracing` macro in the workspace for content-like
field names and format arguments. A line that is a false positive may carry a `telemetry: allow` comment
with a reason.

## Span names

| Operation | Span name | Created by |
|---|---|---|
| Request from a client | `cerag.request <operation>` | `spans::request` |
| MCP request (server side) | `<method> [<tool>]`, for example `tools/call search` | `spans::mcp_server` |
| Agent run | `invoke_agent <agent>` | `spans::invoke_agent` |
| Tool call | `execute_tool <tool>` | `spans::execute_tool` |
| Model call | `chat <model>` | `spans::chat` |
| Embedding call | `embeddings <model>` | `spans::embeddings` |
| Internal step | `cerag.<component>.<operation>` | `spans::internal` |

External names follow the OpenTelemetry GenAI and MCP semantic conventions. Those conventions are still
in development, so every convention-specific name lives in `spans.rs`; a rename upstream is a change in
that one file. CERAG's own attributes use the `cerag.` prefix and do not change.

## Events

Internal events (`events::Event`) have stable names: `tool_called`, `retriever_queried`, `model_called`,
`sandbox_exec`, `gate_finished`, `generation_published`, and `cost_recorded` from the cost meter. Each is
emitted on the current span with `cerag.event` (the name) and `cerag.payload` (the event as JSON).

## Flight recorder

Structured events, decision records, metrics and replay are described in `docs/recorder.md` (BP-57).
The split is strict: logs and spans carry no content; the run bundle is the trace store and is written
only when asked for.

## Trace context

- An incoming W3C `traceparent` (for example in MCP `_meta`) is continued with `continue_trace`, so client
  and server spans form one trace.
- Tool results report `current_trace_id()`; downstream calls get `current_traceparent()`.

## Cost

`CostMeter::record_cost(kind, units, price, attribution)` records model tokens, embedding tokens, rerank
calls, sandbox seconds, storage and egress, attributed to tenant, repository, task class and task. Totals
group by any of the four. Unknown prices are recorded as unknown, never as zero. Each known cost also
counts towards `cost.micro_usd{tenant,task_class,kind}`, and with `CERAG_COST_LEDGER` set it is appended
to the ledger that `cerag cost` reads (BP-27, `docs/observability.md`).

## Configuration

| Variable | Effect |
|---|---|
| `CERAG_LOG` | `off` (default), `text` or `json` logs on standard error |
| `CERAG_LOG_FILTER` | `tracing` filter, default `info` |
| `CERAG_RECORD` | A directory: record events, decision records, spans, metrics and the tool cassette into that run bundle. `off`: no recording. See `docs/recorder.md` |
| `CERAG_RECORD_TAG` | A label on every record of the process |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` or `OTEL_EXPORTER_OTLP_ENDPOINT` | Export spans over OTLP/HTTP; needs a build with the `otlp` feature |
| `CERAG_METRICS_LISTEN` | An address (`0.0.0.0:9464`): serve `GET /metrics` in the Prometheus format (BP-27) |
| `CERAG_EXPLAIN_DIR`, `CERAG_EXPLAIN_DAYS` | Keep explanation records in daily files for this many days (30 by default). See `docs/observability.md` |
| `CERAG_COST_LEDGER` | A directory: append every recorded cost to this process's file in it, for `cerag cost` |
