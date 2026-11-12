# 0003. Implementation language: Rust for services, Python for evaluation

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** D2 in `requirement.md` Section 22
- **Owners:** Tech lead
- **Review date:** M1 gate

## Context

The core parses untrusted input at high throughput, embeds tree-sitter and Tantivy, ships as one local binary, and must have predictable memory use.

## Options

| Option | Pros | Cons |
|---|---|---|
| Rust | Native tree-sitter and Tantivy, gitoxide, memory safety, single static binary | Smaller hiring pool, slower onboarding |
| Go | Fast builds, simple concurrency, Zoekt is Go | Weaker fit for tree-sitter and Tantivy; garbage-collector pauses |
| Python core | Fastest to write | Too slow for indexing; packaging a daemon is hard |

## Decision

Rust for services and the `cerag` binary; Python for evaluation and ML tooling; TypeScript and Python for the code-mode client libraries.

## Consequences

The workspace (BP-01) is Rust, pinned in `rust-toolchain.toml`. Hiring targets Rust experience for the indexing and platform roles. Accepted by default under the BP-02 rule: a blocking decision not made within the phase takes the recommendation in `requirement.md` Section 22 and is revisited at the M1 gate.
