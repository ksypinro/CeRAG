# 0004. Lexical engine: in-process index, Zoekt evaluated for server mode

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D3 in `requirement.md` Section 22
- **Owners:** Retrieval engineer
- **Review date:** BP-09 exit

## Context

Agents run regular-expression and literal searches constantly. The local engine must answer in milliseconds from an index that also covers uncommitted edits.

## Options

| Option | Pros | Cons |
|---|---|---|
| In-process trigram index plus Tantivy BM25F | One binary; shares the overlay model; full control of ranking | More code to own |
| Zoekt as a sidecar | Proven at code-host scale | A second process and language locally; harder overlay integration |
| ripgrep only | No index | Slow on large monorepos |

## Decision

Build an in-process positional n-gram index and a Tantivy BM25F index for local mode. In BP-09, benchmark the server-mode case against Zoekt on one class L repository and record the result in a follow-up ADR.

## Consequences

BP-09 owns the index format and the Zoekt comparison. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
