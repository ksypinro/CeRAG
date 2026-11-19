# BP-32: frontier retrieval trials

BP-32 tries seven ideas behind flags and keeps the ones that win (RET-061 to RET-064, TOOL-061, TOOL-062,
TOOL-064, TOOL-065, TOOL-067, CTX-072, SEC-086, EVAL-078, NFR-092). Each trial has a decision record
here.

**Scope (decided 2026-11-19).**
- **Chat models: offline only.** No chat model was called. `locate`, the pruner's model variant and the context-rot test are built and tested against scripted models. Their trials are recorded as not run.
- **Code mode:** the libraries and the socket are built now. The sandbox comes with BP-36.
- **Issue localisation:** run on SWE-bench Lite issues of three small Python repositories (pytest, pylint, requests). The dense and reranking profiles use OpenRouter, under a $0.50 cap; they spent $0.27 (`spend.jsonl`).

| Trial | Record | Decision |
|---|---|---|
| Issue-localisation route (RET-064) | `issue-route.md` | **enable** the lexical route (MRR@10 0.212 to 0.379); keep dense and reranking off on it: +0.178 more, but $0.00124 per query against the $0.001 budget |
| Progressive disclosure (TOOL-062) | `disclosure.md` | ship as the opt-in `progressive` profile; agent trial not run |
| Goal-aware pruning (TOOL-065) | `pruning.md` | keep off: the lexical pruner loses the answer too often |
| `locate` subagent (RET-061, TOOL-067) | `locate.md` | not run (no chat model); not exposed as a tool |
| Late-interaction retrieval (RET-062) | `late-interaction.md` | not run: no multi-vector model reachable without downloads |
| Contextualised chunk embeddings (RET-063) | `contextualised.md` | not run: no contextualised model reachable without downloads |
| Code-mode libraries and skill (TOOL-061, TOOL-064, SEC-086) | `codemode.md` | libraries, socket and skill ship; script execution deferred to BP-36's sandbox |
| Context-rot test (EVAL-078) | `context-rot.md` | harness built; not run; ceilings not calibrated |

## Data

- **SWE-bench Lite.** `python3 -I ml/fetch_swebench.py` gets the issues and gold files of `princeton-nlp/SWE-bench_Lite` for pytest-dev/pytest, pylint-dev/pylint and psf/requests: 29 issues. It also makes partial clones of the three repositories, into `eval/data/swebench/` (git-ignored). Each issue is indexed at its own base commit, under a ref of its own.
- **Repository-level set from BP-31.** Used for pruning: `eval/data/crates/`, 300 queries over 150 public crates.

## Commands

```bash
cerag eval issues --set eval/data/swebench --model ID --reranker ID --ledger docs/eval/bp32/spend.jsonl --out docs/eval/bp32/runs/issues [--profiles L2,I2,L4,I4]
```

```bash
cerag eval prune --repo eval/data/crates/repo --queries eval/data/crates/queries.jsonl --out docs/eval/bp32/runs/prune
```

```bash
cerag codemode generate --out sdk
```

```bash
cerag codemode serve --socket PATH --repo DIR
```

```bash
PYTHONPATH=eval/src python3 -m cerag_eval layers ...
```

The `layers` command applies the same gate rules as BP-31.
