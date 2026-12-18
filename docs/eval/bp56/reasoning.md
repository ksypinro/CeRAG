# Reasoning-aware reranking, query decomposition and hypothetical code (RET-065, RET-068)

**Decision: NOT YET DECIDED; all three stay OFF.** They are built, tested offline, and behind ablation flags
that default to off. The paid trial is approved (OpenRouter, public data only, $0.25 cap) but has not run
yet. This record will hold its paired comparisons when it does.

## What exists

All three use a chat model through the gateway, with task class `search.reason`. That path handles
admission by data class and policy, redaction, the spend cap and metering. Any failure leaves the search
as it was, with a note.

1. **Listwise reasoning rerank (RET-065).**
   - **What it does.** After the cross-encoder rerank, it reorders the top hits (at most 20, each cut to
     1,200 characters). The prompt is fitted to an explicit budget of 12,000 input and 800 output tokens.
     The model reasons, then writes one `ORDER:` line.
   - **When it runs.** `RetrievalLayers.reasoning_rerank`:
     - `Off` (default);
     - `Auto`: change and issue queries, and multi-hop queries — "why", "what happens when", "who
       calls", "call chain", from–to questions;
     - `Always`.

     Only concept, change and issue routes are eligible.
   - **Output.** Each reranked hit's reason gains "· reasoned #N".
2. **Query decomposition (RET-068).** On change and issue routes, the model splits the request into at most
   four focused queries. Each becomes a ranked path whose results are fused with the rest.
3. **Hypothetical code (RET-068).** On the same routes, the model writes the code a fix would likely touch.
   It is searched as a salient path, which matches identifiers and literals that the request's prose lacks.

The evaluation harness takes profile suffixes `R` (reasoning), `Q` (decomposition) and `H` (hypothetical
code) on `cerag eval issues` and `cerag eval ablate`, with `--chat MODEL` and `--sample N`.

## Evidence so far

- **Offline tests.** `crates/cerag-models/src/reasoning.rs` has 5 unit tests: prompt fitting, `ORDER:`
  parsing, sub-query and code parsing. `crates/cerag-tools/tests/reasoning.rs` has 4 tests with a scripted
  model:
  - every technique is off by default;
  - `Auto` reranks a multi-hop query but not a plain concept query;
  - `Always` reranks both;
  - an unreadable answer keeps the order and adds a note;
  - decomposition and hypothetical code add paths on a change route and find the right files.
- **Plumbing dry run.** The paid commands were run against a local stand-in server with a dummy key and a
  scratch ledger. They metered $0.0059 for the profiles below; the stand-in's answers are junk, so its scores
  mean nothing. The real run is estimated at about $0.02.
- **Free baseline today (I2, lexical issue route, 29 SWE-bench Lite issues).**

| Profile | MRR@10 | hit@1 | Recall@5 | Recall@10 | p95 |
|---|---|---|---|---|---|
| I2 | 0.299 | 0.207 | 0.379 | 0.586 | 558 ms |

  BP-32 measured I2 at MRR@10 0.379. Ranking changes since then moved it, and today's figure is the
  baseline the trial compares against. Rows are in `runs/issues-free/`.

## The trial (approved, not run)

```bash
cerag eval issues --set eval/data/swebench --model qwen/qwen3-embedding-4b --reranker cohere/rerank-5-fast --chat deepseek/deepseek-v4.1-flash --profiles I2,I2R,I2Q,I2H,I2RQH --cap 0.25 --ledger docs/eval/bp56/spend.jsonl --out docs/eval/bp56/runs/issues
```

```bash
cerag eval ablate --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl --chat deepseek/deepseek-v4.1-flash --profiles B2,B2R --sample 60 --cap 0.25 --ledger docs/eval/bp56/spend.jsonl --out docs/eval/bp56/runs/crates
```

- **Pairs.** I2R, I2Q, I2H and I2RQH are each compared with I2 on the issues. B2R is compared with B2 on 60
  public crate queries.
- **Gate.** The same rules as BP-31: paired bootstrap under three seeds, an improving class with 20 or more
  queries, no regression beyond 0.02, and a cost of at most $0.001 per query. The latency budget is waived for
  hosted round trips, as in BP-32.
- **Fallback.** If a technique wins only on some classes, it is enabled only for those, through `Trigger::Auto`
  and the route classes.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
