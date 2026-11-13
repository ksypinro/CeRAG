# 0015. MCP protocol layer: the official Rust SDK (`rmcp`)

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan Section 5.3, "MCP", and BP-11 task 11.1 (the SDK spike)
- **Owners:** Tech lead
- **Review date:** Each MCP revision, and BP-22 (Streamable HTTP for server mode)

## Context

The plan uses the official Rust SDK if it supports revision 2026-07-28 when BP-11 starts, and an
in-house JSON-RPC and transport layer otherwise. ADR 0010 targets 2026-07-28 and negotiates down to
2025-11-25.

## The spike

`rmcp` 3.10.0 (Apache-2.0) was checked against what BP-11 needs:

| Need | `rmcp` 3.10 |
|---|---|
| 2026-07-28: `server/discover`, version and client capabilities read from `_meta` on every request, required `_meta` keys enforced | Yes |
| `resultType` on every result, removed for 2025-11-25 peers | Yes |
| Time-to-live and cache scope on list results | Yes (`with_ttl_ms`, `with_cache_scope`); conservative values filled in when missing |
| 2025-11-25 `initialize` handshake and version negotiation | Yes; the supported set is the server's to declare |
| Trace context (`traceparent`) in `_meta` | Yes |
| Tool annotations, output schemas, structured content, resource links | Yes |
| stdio transport; Streamable HTTP for later | Yes; both are features |

The conformance tests in `crates/cerag-mcp/tests/conformance.rs` drive the server over the raw wire
format for both revisions, and `crates/cerag-cli/tests/tools.rs` drives `cerag mcp` as a child process.
Both pass.

## Options

| Option | Pros | Cons |
|---|---|---|
| `rmcp` (chosen) | Implements both revisions; maintained by the protocol's authors, so revisions arrive with the spec | Async (`tokio`) and a larger dependency tree than an in-house layer |
| In-house JSON-RPC layer | Small and synchronous | We would own negotiation, `_meta` rules, caching hints and every future revision |

## Decision

- Use `rmcp` with only the `server` and `transport-io` features.
- Keep CERAG's logic out of the protocol layer. Tools are synchronous, in `cerag-tools`, behind
  `cerag-api`. `cerag-mcp` is a thin adapter that runs tools on blocking threads.
- Build tool definitions and results from JSON. `rmcp`'s model types are `non_exhaustive`, so
  CERAG's manifest stays the single source of truth for what clients see.

## Consequences

- `tokio` enters the dependency tree, in `cerag-mcp` only.
- Input validation stays ours. It runs before every tool and returns tool execution errors
  (TOOL-046). `rmcp`'s own schema validation is bypassed: `get_tool` is not overridden.
- Streamable HTTP for server mode is a feature switch on the same SDK (BP-22).
