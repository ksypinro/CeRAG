# I2R: listwise reasoning rerank on the issue route (layer gate, RET-040)

**Decision: ENABLE.** I2R (listwise reasoning rerank on the issue route) against I2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| I2 rr10 | 0.299 |
| I2R rr10 | 0.505 |
| Difference, all queries | +0.206 [+0.050, +0.373] (MDE 0.227) |
| p95 latency | 3088 ms (waived) |
| Latency added over I2, per query | p50 1741 ms, p95 2915 ms |
| Cost per query | $0.000152 (budget $0.0010) |

## By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| python | 29 | +0.206 [+0.050, +0.373] (MDE 0.227) | yes | no |

## Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **python**.
2. No regression beyond 0.02: **none**.
3. Cost within budget, latency budget waived: **yes**.

## Setup

- Rows: docs/eval/bp56/runs/issues
- Chat model: deepseek/deepseek-v4.1-flash through OpenRouter (public data only)

## Notes

- The latency budget is waived: by the project owner on 2026-11-19 (BP-32), while models are reached through OpenRouter: hosted round trips from a laptop are not the shipped deployment's latency. Latency is still measured and reported: this layer adds p50 1741 ms and p95 2915 ms per query, the model calls' round trips to the hosted provider from this machine.

## Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
