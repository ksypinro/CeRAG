# Issue-localisation route (RET-064)

Two decisions: the route itself (I2 against L2, lexical only, no model), and dense retrieval with reranking on the route (I4 against I2). L profiles route issues as before RET-064 (a stack frame makes them Literal; otherwise Concept). Per language: every issue here is Python, so the only class is `python`.

| Profile | MRR@10 | hit@1 | Recall@5 | Recall@10 | p95 latency | $ per query |
|---|---|---|---|---|---|---|
| L2 | 0.212 | 0.138 | 0.379 | 0.414 | 94 ms | $0.00000 |
| I2 | 0.379 | 0.241 | 0.586 | 0.724 | 95 ms | $0.00000 |
| L4 | 0.235 | 0.172 | 0.379 | 0.414 | 119 ms | $0.00003 |
| I4 | 0.557 | 0.448 | 0.724 | 0.862 | 4307 ms | $0.00124 |

With the old routes, 1 of 29 issues failed outright (a long issue became a pattern too large to compile) and score as misses. Indexing every base commit with the embedding model cost $0.2382.

## I2: the issue route, lexical (layer gate, RET-040)

**Decision: ENABLE.** I2 (the issue route, lexical) against L2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| L2 rr10 | 0.212 |
| I2 rr10 | 0.379 |
| Difference, all queries | +0.166 [+0.017, +0.329] (MDE 0.214) |
| p95 latency | 95 ms (waived) |
| Latency added over L2, per query | p50 2 ms, p95 26 ms |
| Cost per query | $0.000000 (budget $0.0010) |

### By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| python | 29 | +0.166 [+0.017, +0.329] (MDE 0.214) | yes | no |

### Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **python**.
2. No regression beyond 0.02: **none**.
3. Cost within budget, latency budget waived: **yes**.

### Setup

- Set: 29 SWE-bench Lite issues (pytest 17, requests 6, pylint 6), each indexed at its base commit
- Gold: the file each issue's fix changed (one per issue)
- Models (I4, L4): qwen/qwen3-embedding-4b, cohere/rerank-5-fast through OpenRouter
- Rows: `docs/eval/bp32/runs/issues`

### Notes

- The latency budget is waived: by the project owner on 2026-11-19, while models are reached through OpenRouter (hosted round trips from a laptop are not the shipped deployment's latency). Latency is still measured and reported: this layer adds p50 2 ms and p95 26 ms per query, the model calls' round trips to the hosted provider from this machine.

### Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_

## I4: dense retrieval and reranking on the issue route (layer gate, RET-040)

**Decision: KEEP OFF (over budget).** I4 (dense retrieval and reranking on the issue route) against I2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| I2 rr10 | 0.379 |
| I4 rr10 | 0.557 |
| Difference, all queries | +0.178 [+0.030, +0.328] (MDE 0.205) |
| p95 latency | 4307 ms (waived) |
| Latency added over I2, per query | p50 2494 ms, p95 4249 ms |
| Cost per query | $0.001238 (budget $0.0010) |

### By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| python | 29 | +0.178 [+0.030, +0.328] (MDE 0.205) | yes | no |

### Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **python**.
2. No regression beyond 0.02: **none**.
3. Cost within budget, latency budget waived: **no**.

### Setup

- Set: 29 SWE-bench Lite issues (pytest 17, requests 6, pylint 6), each indexed at its base commit
- Gold: the file each issue's fix changed (one per issue)
- Models (I4, L4): qwen/qwen3-embedding-4b, cohere/rerank-5-fast through OpenRouter
- Rows: `docs/eval/bp32/runs/issues`

### Notes

- The latency budget is waived: by the project owner on 2026-11-19, while models are reached through OpenRouter (hosted round trips from a laptop are not the shipped deployment's latency). Latency is still measured and reported: this layer adds p50 2494 ms and p95 4249 ms per query, the model calls' round trips to the hosted provider from this machine.

### Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
