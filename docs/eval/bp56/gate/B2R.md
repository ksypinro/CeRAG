# B2R: listwise reasoning rerank on 60 public crate queries (layer gate, RET-040)

**Decision: ENABLE.** B2R (listwise reasoning rerank on 60 public crate queries) against B2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| B2 rr10 | 0.294 |
| B2R rr10 | 0.470 |
| Difference, all queries | +0.177 [+0.079, +0.276] (MDE 0.136) |
| p95 latency | 2847 ms (waived) |
| Latency added over B2, per query | p50 1660 ms, p95 2546 ms |
| Cost per query | $0.000094 (budget $0.0010) |

## By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| change | 6 (too few to decide) | +0.068 [-0.302, +0.429] (MDE 0.501) | no | no |
| concept | 43 | +0.237 [+0.114, +0.359] (MDE 0.169) | yes | no |
| literal | 8 (too few to decide) | +0.000 [+0.000, +0.000] (MDE 0.000) | no | no |
| regex | 3 (too few to decide) | +0.000 [+0.000, +0.000] (MDE 0.000) | no | no |

## Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **concept**.
2. No regression beyond 0.02: **none**.
3. Cost within budget, latency budget waived: **yes**.

## Setup

- Rows: docs/eval/bp56/runs/crates
- Chat model: deepseek/deepseek-v4.1-flash through OpenRouter (public data only)

## Notes

- The latency budget is waived: by the project owner on 2026-11-19 (BP-32), while models are reached through OpenRouter: hosted round trips from a laptop are not the shipped deployment's latency. Latency is still measured and reported: this layer adds p50 1660 ms and p95 2546 ms per query, the model calls' round trips to the hosted provider from this machine.

## Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
