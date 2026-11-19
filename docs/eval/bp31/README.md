# BP-31: model selection and the ablation gate

BP-31 chooses an embedding model on code, not on public leaderboards (RET-036). It also decides, with
data, which retrieval layers ship: B3 dense retrieval, B4 reranking and B5 graph expansion (RET-040,
RET-067).

## Results (2026-11-19)

**Spend:** $0.51 of the $2 cap. It is recorded in `spend.jsonl` and in the development ledger.

| Model | Spend |
|---|---|
| qwen3-embedding-4b (repository index and queries) | $0.25 |
| cohere/rerank-5-fast | $0.18 |
| The six-model bake-off, all other models | $0.08 |

A provider error (HTTP 520) stopped the first repository run. The 14,639 vectors it had paid for were kept and reused, so nothing was paid twice.

**Bake-off (`bakeoff.md`):**
- qwen3-embedding-4b, with open weights, is best on CoSQA: nDCG@10 0.350, against 0.322 for the best hosted model, voyage-4-lite.
- int8 and binary scans with the top 200 rescored lose nothing on any model.
- qwen3-embedding-4b truncated to 640 dimensions loses nothing.
- Three open-weight models qualify for air-gapped use: qwen3-embedding-4b, bge-base-en-v1.5 and all-MiniLM-L6-v2.

**Layers.** MRR@10 on 300 repository-level queries:

| Profile | MRR@10 | p95 latency | Gate |
|---|---|---|---|
| B2 lexical | 0.346 | 76 ms | baseline |
| B3 + dense | 0.509 (+0.162, significant) | 2,136 ms | **enable** |
| B4 + reranking | 0.694 (+0.185 over B3, significant) | 5,382 ms | **enable** |
| B5 + graph expansion | 0.694 (+0.000) | 2,895 ms | keep off: no effect |

The project owner waived the latency rule on 2026-11-19, while models are reached through OpenRouter. From a laptop, the hosted round trips add 0.8 s p50 for embedding and 1.0 s p50 for reranking. Latency is still measured and reported in every record.

Dense retrieval and reranking pass the quality and cost rules by a wide margin, so the profile is **B4**:
- dense retrieval with qwen3-embedding-4b;
- reranking with cohere/rerank-5-fast;
- graph expansion off.

## Records in this directory

| File | What it is |
|---|---|
| `bakeoff.md` | The model bake-off. For each model: quality, latency, price, dimensions, input limit and licence, and index size and quality at each precision. Also which open-weight models qualify for air-gapped use. |
| `B3.md`, `B4.md`, `B5.md` | The decision record for each layer under the RET-040 rules. |
| `frontier.md`, `frontier.svg` | The cost-quality frontier of B2 to B5, overall and by task class (RET-067). |
| `spend.jsonl` | Every paid call the gateway made for BP-31: provider, model, purpose, tokens and dollars. It holds no content. |
| `runs/` | The per-query rows and summaries the records were computed from. |

## Data

Only public data is sent to a provider. Nothing from CERAG's own repository is sent.

- **Public code-search set (RET-052).** CoSQA from CoIR (`CoIR-Retrieval/cosqa` on Hugging Face):
  - 20,604 Python functions and 500 test queries written by people, with judgements;
  - fetched with `python3 -I ml/fetch_cosqa.py` into `eval/data/cosqa/`, which is git-ignored, so the data is never committed.

  The set compares models. It is not repository-level, so it does not decide layers.
- **Repository-level set.**
  - **Corpus:** 150 public crates from the local cargo registry, one directory each.
  - **Queries:** 300 queries, each the first sentence of a function's doc comment. That doc comment is removed from the indexed copy, so the answer's own words are not in the index. A query whose text survives elsewhere in the copy is dropped.
  - **Gold:** the function's file and line.
  - **Build:** `python3 -I ml/masked_crates.py <registry src> eval/data/crates --crates 150 --queries 300`.

  It stands in for the private set until the pilot repositories exist (D12).

## Models and spend

- **Access.** Models are reached through OpenRouter. On 2026-11-17 the project owner chose OpenRouter over downloading open weights, with a **$2 hard cap**.
  - The gateway enforces the cap with `SpendCap`, before each call.
  - The ledger (`spend.jsonl`) carries spend across runs.
  - A model without a price is refused.
  - BP-31's total is also recorded in the development ledger, which holds the $20 cap (`python -m cerag_eval layers --spend`).
- **Candidates:** `cerag_models::adapters::openrouter::candidates()`, with prices of 2026-11-17.
  - Three hosted embedding models: `openai/text-embedding-3-small`, `mongodb/voyage-4-lite` and `mongodb/voyage-code-4`.
  - Three with open weights: `qwen/qwen3-embedding-4b`, `baai/bge-base-en-v1.5` and `sentence-transformers/all-minilm-l6-v2`.
  - Rerankers: `cohere/rerank-5-fast`, plus NVIDIA's free reranker as an open-weight alternative.
- **Key.** The key comes from `CERAG_KEY_OPENROUTER` and is never written anywhere.

## Commands

```bash
cerag eval bakeoff --set eval/data/cosqa --models ID,ID,... --ledger docs/eval/bp31/spend.jsonl --out docs/eval/bp31/runs/bakeoff
```

```bash
cerag eval ablate --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl --model ID --reranker ID --ledger docs/eval/bp31/spend.jsonl --out docs/eval/bp31/runs/ablation
```

```bash
PYTHONPATH=eval/src python3 -m cerag_eval layers --ablation docs/eval/bp31/runs/ablation --bakeoff docs/eval/bp31/runs/bakeoff --out docs/eval/bp31 --spend docs/eval/bp31/spend.jsonl
```

- `--estimate` prints what a run would cost and sends nothing.
- Vectors are cached in the segment store, so a re-run sends only what was never embedded.

## Profiles, retrieval-only

| Profile | `search` configuration |
|---|---|
| B2 | Lexical paths: ranked BM25F, symbol and expansion. The dense layer is off (`RetrievalLayers::dense = false`). B2's graph tools are not part of a retrieval-only comparison. |
| B3 | B2 plus dense retrieval (code and text spaces), fused by reciprocal rank. |
| B4 | B3 plus the reranker: top 100 in, 20 out, on Concept and Change routes. |
| B5 | B4 plus graph expansion (RET-043): one hop along resolved `Defines`, `Calls`, `Instantiates` and `Tests` edges from the top 10 fused candidates, adding at most 10 files at half their seed's score. |

**Metrics:**
- Primary: the reciprocal rank of the gold file within the top 10.
- Also reported: hit@1, recall@10, and whether a cited range covers the gold line within the top 10.

**Task classes** are the classes the router gave the queries.

## The gate

The rules are in `eval/src/cerag_eval/layers.py`:
- comparisons are paired by query, with the bootstrap run under three seeds;
- a layer is enabled only if a class with at least 20 queries improves under all three seeds;
- no class may regress by more than 0.02;
- p95 latency must stay within 500 ms for B3 and 1.5 s for B4 and B5, unless the latency rule is waived with a recorded reason (`--waive-latency`), as it is for these runs;
- cost must stay within $0.001 per query;
- when the data is inconclusive, the simpler configuration stays, and the record gives the minimum detectable effect.

A person signs each record.
