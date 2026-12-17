# B2DS: generated descriptions and file summaries (layer gate, RET-040)

**Decision: ENABLE.** B2DS (generated descriptions and file summaries) against B2, paired by query, bootstrap under seeds 0, 1, 2; primary metric rr10 (reciprocal rank of the gold file within the top 10).

| | Value |
|---|---|
| B2 rr10 | 0.359 |
| B2DS rr10 | 0.473 |
| Difference, all queries | +0.114 [+0.075, +0.154] (MDE 0.057) |
| p95 latency | 89 ms (budget 500 ms) |
| Latency added over B2, per query | p50 8 ms, p95 18 ms |
| Cost per query | $0.000000 (budget $0.0010) |

## By task class

| Class | Queries | Difference [interval across seeds] | Improves | Regresses |
|---|---|---|---|---|
| change | 26 | +0.177 [+0.061, +0.312] (MDE 0.177) | yes | no |
| concept | 212 | +0.140 [+0.087, +0.194] (MDE 0.076) | yes | no |
| literal | 53 | +0.000 [+0.000, +0.000] (MDE 0.000) | no | no |
| regex | 9 (too few to decide) | +0.000 [+0.000, +0.000] (MDE 0.000) | no | no |

## Rules

1. Improvement: at least one class with 20 or more queries whose interval lies above zero under all three seeds: **change, concept**.
2. No regression beyond 0.02: **none**.
3. Latency and cost within budget: **yes**.

## Setup

- Repository: eval/data/crates/repo (public crates with the queried doc comments removed)
- Queries: 300
- Base: B2: lexical retrieval with the deterministic chunk header (RET-032), no model at query time
- Rows: `docs/eval/bp53/runs`
- Generation model: deepseek/deepseek-v4.1-flash
- Generated layer: 33850 valid artefacts: 28945 descriptions of 29031 code chunks, 4126 file, 778 directory and 1 repository summaries
- Model calls: 7812 in 2 pass(es)
- Refused by the checks, all passes: 331 (1: a sentence is 1 to 400 bytes; 6: a sentence may not address an agent ("you must"); 324: a sentence may not copy the code it cites); a refused chunk was asked again in the next pass
- Malformed replies, all passes: 174
- Generation spend (one-time, BP-53 ledger): $0.8220

## Notes

- The corpus is popular public crates, and the queries are their own doc comments (removed from the indexed copy). A model that has seen these crates may write descriptions close to the removed comments, so the measured gain is an upper bound for private code, which no model has seen. A private-repository ablation is needed before the layer is enabled beyond public code.
- Generation is one-time per blob and model: unchanged code reuses its artefacts by key; an artefact stops counting as soon as any file it cites changes (INC-096). Query-time cost is zero: the fields are local BM25 indexes.
- Results never carry generated text: a field only ranks code, and a hit counts only while its file still has the cited blob.

## Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
