# Reasoning-aware reranking, query decomposition and hypothetical code (RET-065, RET-068)

| Technique | Gate (BP-31 rules) | Decision |
|---|---|---|
| Listwise reasoning rerank (RET-065) | **ENABLE** on both sets: issues MRR@10 0.299 to 0.505 (+0.206 [+0.050, +0.373]); crates 0.294 to 0.470 (+0.177 [+0.079, +0.276]), the concept class +0.237 [+0.114, +0.359] | **Enable.** It runs on concept, change and issue routes whenever a chat model is attached (default `Trigger::Always`), as BP-31's cross-encoder runs whenever a reranker is configured. It adds p50 1.7 s and p95 2.9 s per search. Nothing attaches a chat model by default. |
| Query decomposition (RET-068) | KEEP OFF (inconclusive): −0.046 [−0.220, +0.112] | **Keep off.** |
| Hypothetical code (RET-068) | KEEP OFF (inconclusive): −0.032 [−0.158, +0.074] | **Keep off.** |
| All three together | ENABLE against I2 (+0.248), but against the rerank alone +0.041 [−0.129, +0.221] | No gain over the rerank alone, at about three times the added latency. **Not used.** |

The paid trial ran on 2026-12-18. It used deepseek/deepseek-v4.1-flash through OpenRouter, on public data only
(29 SWE-bench Lite issues, and 60 evenly spaced queries over 150 public crates), and spent **$0.0220** of the
$0.25 cap (`spend.jsonl`). The gate records for each pair are in `gate/`.

## What exists

All three use a chat model through the gateway, with task class `search.reason`. That path handles
admission by data class and policy, redaction, the spend cap and metering. Any failure leaves the search
as it was, with a note.

1. **Listwise reasoning rerank (RET-065).**
   - **What it does.** After the cross-encoder rerank, it reorders the top hits (at most 20, each cut to
     1,200 characters). The prompt is fitted to an explicit budget of 12,000 input and 800 output tokens.
     The model reasons, then writes one `ORDER:` line.
   - **When it runs.** `RetrievalLayers.reasoning_rerank`:
     - `Off`;
     - `Auto`: change and issue queries, and multi-hop queries — "why", "what happens when", "who
       calls", "call chain", from–to questions;
     - `Always` (the default since this trial).

     Only concept, change and issue routes are eligible.
   - **Output.** Each reranked hit's reason gains "· reasoned #N".
2. **Query decomposition (RET-068).** On change and issue routes, the model splits the request into at most
   four focused queries. Each becomes a ranked path whose results are fused with the rest.
3. **Hypothetical code (RET-068).** On the same routes, the model writes the code a fix would likely touch.
   It is searched as a salient path, which matches identifiers and literals that the request's prose lacks.

The evaluation harness takes profile suffixes `R` (reasoning), `Q` (decomposition) and `H` (hypothetical
code) on `cerag eval issues` and `cerag eval ablate`, with `--chat MODEL` and `--sample N`.

## Offline evidence

- **Offline tests.** `crates/cerag-models/src/reasoning.rs` has 5 unit tests: prompt fitting, `ORDER:`
  parsing, sub-query and code parsing. `crates/cerag-tools/tests/reasoning.rs` has 4 tests with a scripted
  model:
  - without a model nothing runs; with one and the default layers, only the rerank runs;
  - `Auto` reranks a multi-hop query but not a plain concept query;
  - `Always` reranks both;
  - an unreadable answer keeps the order and adds a note;
  - decomposition and hypothetical code add paths on a change route and find the right files.
- **Plumbing dry run.** Before the paid run, the commands ran against a local stand-in server with a dummy
  key and a scratch ledger; $0.0059 was metered there. The real run cost $0.0220.

## Results

| Profile | MRR@10 | hit@1 | Recall@5 | Recall@10 | p95 | $ per query |
|---|---|---|---|---|---|---|
| I2 (lexical issue route) | 0.299 | 0.207 | 0.379 | 0.586 | 437 ms | $0.00000 |
| I2R (+ reasoning rerank) | **0.505** | **0.448** | **0.586** | 0.621 | 3,088 ms | $0.00015 |
| I2Q (+ decomposition) | 0.253 | 0.172 | 0.414 | 0.552 | 1,971 ms | $0.00005 |
| I2H (+ hypothetical code) | 0.267 | 0.172 | 0.414 | 0.517 | 3,687 ms | $0.00009 |
| I2RQH (all three) | 0.547 | 0.517 | 0.586 | 0.655 | 9,857 ms | $0.00027 |
| B2 (crates, lexical) | 0.294 | 0.167 | — | 0.583 | 362 ms | $0.00000 |
| B2R (+ reasoning rerank) | **0.470** | **0.367** | — | 0.650 | 2,847 ms | $0.00009 |

- **The rerank mostly reorders.** On the issues, hit@1 rises by +0.241 [+0.034, +0.448], while Recall@10 rises
  only +0.034. The model puts the right file first; it seldom finds a file the lexical route missed.
- **Decomposition and hypothetical code broaden recall slightly.** Recall@5 goes from 0.379 to 0.414. But their
  extra paths dilute the ranking, so MRR falls.
- **Every query ran.** No query degraded: the model always returned a readable `ORDER:` line.

## Commands

```bash
cerag eval issues --set eval/data/swebench --model qwen/qwen3-embedding-4b --reranker cohere/rerank-5-fast --chat deepseek/deepseek-v4.1-flash --profiles I2,I2R,I2Q,I2H,I2RQH --cap 0.25 --ledger docs/eval/bp56/spend.jsonl --out docs/eval/bp56/runs/issues
```

```bash
cerag eval ablate --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl --chat deepseek/deepseek-v4.1-flash --profiles B2,B2R --sample 60 --cap 0.25 --ledger docs/eval/bp56/spend.jsonl --out docs/eval/bp56/runs/crates
```

Gate: the BP-31 rules (`cerag_eval.layers.decide`). These are a paired bootstrap under three seeds, an
improving class with 20 or more queries, no regression beyond 0.02, and a cost of at most $0.001 per query.

## How it is enabled, and the latency

- **Default.** `RetrievalLayers.reasoning_rerank` now defaults to `Always`, the measured configuration. A
  search reranks with the model whenever `Engine::reasoner` is set, which mirrors how BP-31 enabled the
  cross-encoder.
- **Nothing attaches a chat model yet.** Outside evaluation, no deployment attaches a chat model, just as
  none configures the cross-encoder. Sending a private repository's code to a hosted model also needs a
  data-class approval through the gateway. Nothing changes for current users.
- **Latency is the plan's named risk.** Rule 3's latency budget is waived, as in BP-32, for hosted round
  trips. But a reasoning model's added time is not only the round trip: it reasons in up to 800 output
  tokens before its `ORDER:` line. A deployment that attaches a model accepts about 1.7 s at p50 per concept,
  change or issue search. It can set `Trigger::Auto` (change and issue routes, and multi-hop concept
  questions) or `Off`. `Auto` is not measured: the trial used `Always`, and plain concept queries, which
  `Auto` skips, gained the most on the crates.

## Limits

- One chat model, 29 issues (all Python), and 60 crate queries. The crate classes other than concept had too
  few queries to decide.
- Today's I2 baseline (0.299) is lower than BP-32's 0.379, because of ranking changes since then. Both arms
  ran on today's code.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
