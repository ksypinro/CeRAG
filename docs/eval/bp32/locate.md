# `locate`: the retrieval subagent (RET-061, TOOL-067, CTX-072, NFR-092)

**Decision: not run.** BP-32 called no chat model (offline only, decided 2026-11-19). `locate` is built and tested, but it is not exposed as a tool: TOOL-067 exposes it only when RET-061, the retrieval-subagent profile, is enabled.

## What was built (`cerag_tools::locate`)

- **The model.** A fast model is called through the gateway, so approval, policy, redaction, metering and the spend cap all apply.
- **Its tools:** `search`, `open`, `outline` and `symbol`.
- **Turns.** At most 4. The last turn offers no tools, so the model must answer.
- **Parallel calls.** At most 8 tool calls run in parallel per turn. Further calls are refused back to the model with a count.
- **Tool results** are given to the model labelled as repository data, never instructions. Each is clipped at 6,000 bytes.
- **The answer** is a JSON array of citations, each with one line of reason. Every citation is checked to resolve in the scope, and the ones that do not are dropped.
- **What returns to the caller** (CTX-072):
  - the citations, with their reasons;
  - counts: turns, tool calls, refused calls, dropped citations and tokens.

  Nothing from the exploration returns; the test checks that an injection string in a tool result does not reach the caller.

## The trial it needs

`locate` against B5 on context precision, recall, latency and cost, on the repository-level set, plus p95 latency for classes S and M against the 5-second objective (NFR-092).

With a fast model such as qwen3.7-flash at $0.03 per million input tokens, 300 queries of about 40,000 input tokens each would cost about $0.40.

## Review

- Reviewer: _(to be signed)_
