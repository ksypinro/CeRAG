# BP-58 step 0: rehearsal

Run on 2026-12-18 at no cost. The whole run (45 tasks, B0 and the full profile, the in-house harness, run
bundles, the issue finder) used `--model rehearsal`: a deterministic stand-in (`RehearsalClient`) that
drives the real tools as a careful agent would. It searches for the task's identifiers, opens up to three
files the searches found, and answers in the task's format. Tokens are counted from each request's actual
size (3.5 characters per token). The stand-in tests the harness, the tools, the recorder and the sizing.
It says nothing about answer quality, so its scores are not results.

## Tokens per run

| Profile | Class | Runs | Mean tokens | 90th percentile | Max | Tool calls | Tool result tokens |
|---|---|---|---|---|---|---|---|
| B0 | T1 | 29 | 31,396 | 51,707 | 116,572 | 5.5 | 6,762 |
| B0 | T3 | 16 | 35,794 | 60,027 | 70,561 | 6.0 | 9,485 |
| Full | T1 | 29 | 47,942 | 59,860 | 98,380 | 6.0 | 7,357 |
| Full | T3 | 16 | 47,070 | 54,619 | 57,141 | 6.0 | 8,910 |
| All | | 90 | 40,296 | 59,860 | 116,572 | | |

At the live model's price the 90 runs would cost $0.19, about $0.002 per run. Each full-profile request
carries about 2,800 tokens of tool definitions against 250 for B0. That is most of the full profile's
extra 12,000 to 16,000 tokens per run over six calls, because the definitions travel with every request.
Prompt caching would remove most of it on a provider that caches.

Per-run rows are in [rehearsal/results.jsonl](rehearsal/results.jsonl).

## The bundles explain every failure

The issue finder read all 90 bundles: 58 failed runs, **0 without an attributed issue**
([rehearsal/issues.md](rehearsal/issues.md)).

| Class | Failed runs | Runs | Cause |
|---|---|---|---|
| retrieval miss | 41 | 41 | The stand-in's keyword searches did not reach the gold file |
| slow stage | 24 | 36 | CERAG `search` over 300 ms on the first, cold calls (debug build) |
| unused evidence | 14 | 14 | A gold file was shown or opened and the stand-in did not cite it |
| loop | 11 | 14 | Results were cut and the stand-in never followed a cursor |
| tool error | 4 | 4 | The stand-in opened paths it had read in prose that do not exist |
| ranking miss | 3 | 3 | A gold file was a candidate and fell below the page |
| wrong route | 0 | 3 | An identifier query found nothing on its route; another route had the gold file |

The wrong-route finding is CERAG's, not the stand-in's: queries such as `query_params` and
`test_path_error` were routed to the identifier paths, found nothing there, and the gold file was in
the near results of another route. It is first on the list for the issue sweep after the live run.

## Problems found and fixed during the rehearsal

1. **The stand-in shared one plan across parallel runs.** With four workers, one conversation's planned
   calls went to another, so B0 bundles held CERAG-style calls and the issue finder reported "a shell
   tool was used although CERAG's tools were offered" on B0 runs. The recorder was right; the stand-in was
   wrong. It now keeps state per conversation, with a test.
2. **The stand-in did not see CERAG's tools,** which the harness presents as `cerag_search`,
   `cerag_open` and so on. Fixed, with a test.
3. **Running offline.** The harness cloned each task repository from GitHub. It now reads a local clone
   named by `CERAG_EVAL_LOCAL_REPOS`, with Git's lazy fetching turned off, so a partial clone never
   downloads behind the harness's back.

## Reproduce

```bash
export CERAG_BIN=$PWD/target/debug/cerag CERAG_EVAL_LOCAL_REPOS=$PWD/eval/data/swebench/repos PYTHONPATH=eval/src
python3 -m cerag_eval run --tasks eval/sets/bp58-tasks.jsonl --profiles B0,B1 --harnesses shell --model rehearsal --price-in 0.05 --price-out 0.20 --seeds 1 --workers 4 --out runs/bp58/rehearsal
python3 -m cerag_eval issues runs/bp58/rehearsal
```
