# I2Q: query decomposition on the issue route (layer gate, RET-040)

**Decision: KEEP OFF (inconclusive).** I2Q (query decomposition on the issue route) against I2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| I2 rr10 | 0.299 |
| I2Q rr10 | 0.253 |
| Difference, all queries | -0.046 [-0.220, +0.112] (MDE 0.227) |
| p95 latency | 1971 ms (waived) |
| Latency added over I2, per query | p50 1208 ms, p95 1607 ms |
| Cost per query | $0.000046 (budget $0.0010) |

## By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| python | 29 | -0.046 [-0.220, +0.112] (MDE 0.227) | no | no |

## Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **none**.
2. No regression beyond 0.02: **none**.
3. Cost within budget, latency budget waived: **yes**.

The data cannot show an effect smaller than the minimum detectable effect (0.227 on all queries); the simpler configuration is kept, as the plan's fallback says.

## Setup

- Rows: docs/eval/bp56/runs/issues
- Chat model: deepseek/deepseek-v4.1-flash through OpenRouter (public data only)

## Notes

- The latency budget is waived: by the project owner on 2026-11-19 (BP-32), while models are reached through OpenRouter: hosted round trips from a laptop are not the shipped deployment's latency. Latency is still measured and reported: this layer adds p50 1208 ms and p95 1607 ms per query, the model calls' round trips to the hosted provider from this machine.

## Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
