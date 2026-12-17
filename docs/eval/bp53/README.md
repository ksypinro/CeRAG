# BP-53: evidence-linked generated knowledge, and its ablation gate

BP-53 adds a derived layer of generated text in which every sentence cites code and expires when that
code changes ([`docs/derived-knowledge.md`](../../derived-knowledge.md)). The layer is used in retrieval
only where its ablation passes (RET-040). This directory holds the decision records.

## Decision (2026-12-17)

| Layer | Record | Gate | Decision |
|---|---|---|---|
| Generated chunk descriptions (ING-094) | [B2D.md](B2D.md) | ENABLE: +0.115 MRR@10 [+0.076, +0.155]; concept and change improve; no regression; +3 ms p50 | **Opt-in** (`CERAG_DERIVED=descriptions`) for repositories with a generated layer; not on by default until a private-repository ablation (below) |
| Generated file summaries (ING-093, as a retrieval field) | [B2S.md](B2S.md) | KEEP OFF: −0.009 overall, concept −0.012 (interval below zero, inside the 0.02 tolerance) | **Off.** Summaries are kept as cited artefacts (`cerag derived show`) but do not rank |
| Both | [B2DS.md](B2DS.md) | ENABLE, but no better than descriptions alone | Not used: descriptions alone |

Why descriptions ship opt-in rather than on: the evaluation corpus is popular public crates, and the
queries are their own doc comments (removed from the indexed copy). A model that has seen these crates
may describe code in words close to the removed comments, so +0.115 is an upper bound for private code.
The gate is mechanically met; enabling by default needs the same ablation on a repository no model has
seen.

The agent-level question the card raises (do repository overviews help agents on architecture
questions?) is not measured here: this gate is retrieval-only. It is an open item for the agent ablations
(BP-58).

## Results

300 queries over 150 crates, release build, paired by query, bootstrap under seeds 0, 1 and 2:

| Profile | hit@1 | MRR@10 | R@10 | line@10 | p95 latency |
|---|---|---|---|---|---|
| B2 (lexical, deterministic header) | 0.250 | 0.359 | 0.667 | 0.043 | 76 ms |
| B2D (+ descriptions) | 0.363 | 0.475 | 0.750 | 0.140 | 82 ms |
| B2S (+ file summaries) | 0.250 | 0.350 | 0.637 | 0.153 | 81 ms |
| B2DS (+ both) | 0.363 | 0.473 | 0.743 | 0.180 | 89 ms |

For reference, BP-31's B3 (dense retrieval with a hosted embedding model) reached 0.509 at a p95 of
2136 ms; descriptions recover most of that gain with no model at query time.

A first run on a debug build measured +324 ms p50 for B2D: each generated hit cost two catalog lookups,
for 200 hits per field. Search now takes the top 50 hits per generated field and looks each file up
once; the release-build rows above are the recorded ones.

## Generation

| | Value |
|---|---|
| Model | deepseek/deepseek-v4.1-flash through OpenRouter, reasoning off, approved for the public eval corpus only (project owner, 2026-12-17, $1 cap) |
| Layer | 28,945 descriptions of 29,031 code chunks; 4,126 file, 778 directory and 1 repository summaries; all cite code |
| Refused by the checks | 331 sentences over all passes: 324 copied the cited code, 6 addressed an agent ("you must"), 1 was too long; 86 chunks have no description |
| Spend | **$0.8220** of the $1 cap ([`spend.jsonl`](spend.jsonl), 7,992 calls), recorded in the development ledger as `bp53` |

How the spend went:

| Step | Calls | Spend |
|---|---|---|
| Pilot on one crate (`aho-corasick`), reasoning on | 89 | $0.0265 |
| Pilot, reasoning off | 91 | $0.0145 |
| Full corpus, 16 workers | 7,198 | $0.7427 |
| Top-up after the per-location layer fix | 614 | $0.0383 |

What the runs found and fixed:

- **Hidden reasoning.** With reasoning on, almost every call was billed the full 1,200 output tokens
  and most replies were cut off before their JSON closed (113 of 692 chunks described). The chat adapter
  now sends `reasoning.enabled = false` for these calls; replies then averaged 260 output tokens.
- **Identical code in several files.** Chunk IDs are content hashes, so the same code in two files
  (for example `cxx.h` vendored into three crates) shares one ID, and the layer kept one entry per ID:
  about 1,700 chunk locations were described but left out of the layer. Entries are now named by
  location (`chunk:<id>@<path>:<line>`); artefact keys did not change, so an offline rebuild recovered
  them, and the top-up regenerated the summaries whose inputs changed.
- **Interleaved ledger lines.** Parallel workers interleaved their spend-ledger appends (37 lines held
  two records; no value was lost). The gateway now writes each line in one write under its lock, and
  the ledger was rewritten one record per line (`python -m cerag_eval derived --normalise`).

## Reproducing

```
cerag derived generate --repo eval/data/crates/repo --model deepseek/deepseek-v4.1-flash \
  --ledger docs/eval/bp53/spend.jsonl --cap 1 --workers 16 --report generation.json
cerag eval ablate --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl \
  --profiles B2,B2D,B2S,B2DS --ledger docs/eval/bp53/spend.jsonl --out docs/eval/bp53/runs
python -m cerag_eval derived --ablation docs/eval/bp53/runs --out docs/eval/bp53 \
  --generation docs/eval/bp53/generation.json --spend docs/eval/bp53/spend.jsonl
```

Generation needs `CERAG_KEY_OPENROUTER`; the key is read by the gateway and never written. The ablation
makes no model call. A second `generate` over unchanged code makes no call either: every artefact is
reused by key.

## Review

- Reviewer: _(to be signed)_
- Date: _(to be signed)_
