# BP-58 run plan (pre-registered)

Written on 2026-12-18, after the rehearsal and before the smoke run. It is not changed after the smoke
run; anything the live run teaches goes into the report as a deviation, with its reason.

## Budget

The owner approved a cap of **$3** for BP-58 (the development total stays under $20; $1.84 was spent
before this phase). Every paid call goes through the budget guard, which refuses a call that would
pass the step's ceiling or the ledger's cap.

| Step | Purpose | Ceiling |
|---|---|---|
| 0. Rehearsal | The whole run on the free stand-in model ([rehearsal.md](rehearsal.md)) | $0 |
| 1. Smoke (`bp58-smoke`) | 3 tasks per profile on the live model; checks prices, the recorder and the estimate | $0.25 |
| 2. Main (`bp58-main`) | The priority list below, in order, until the ceiling | $2.00 |
| 3. Confirmation (`bp58-confirmation`) | Only tasks whose fix changed what the model sees | $0.50 |
| Margin | Never planned for | $0.25 |

## Model, harness and profiles

- **Model:** `deepseek/deepseek-v4.1-flash` through OpenRouter, at $0.05 per million input tokens and
  $0.20 per million output tokens (the price table says $0.199; the guard rounds up). Provider defaults
  for reasoning. Chosen as the cheapest model in the price table that calls tools reliably in BP-56.
- **Harness:** the in-house shell harness only, one seed per pass.
- **B0:** shell-style tools (`list_files`, `search` with ripgrep, `read_file`).
- **Full profile (B1):** CERAG's core tools through `cerag mcp --profile core`, over an index of the task's
  snapshot, with everything CERAG enables by default. No model is attached to CERAG, so the semantic and
  reasoning layers do not run; BP-31 and BP-56 recorded those decisions on retrieval-only metrics.

## Tasks

[`eval/sets/bp58-tasks.jsonl`](../../../eval/sets/bp58-tasks.jsonl), 45 tasks from three public
repositories (pytest, pylint, requests), built offline by `cerag_eval.public_tasks`:

| Class | Tasks | Source | Grade |
|---|---|---|---|
| T1 | 29 | SWE-bench Lite issues; gold is the file the reference fix changed | file hit at 5 |
| T3 | 16 | Commits that change one function's signature; gold is every Python file the commit changed | F1 over files |

T2 needs human-written rubrics and is not measured.

## What is sent to the provider

The public tasks and the public repositories' code the agent reads. With the full profile, also CERAG's
core tool definitions (names, descriptions and schemas from this private repository's tool manifest,
about 2,800 tokens per request). No other content of this repository is sent. The labelled judge set
(`eval/sets/support-calibration.jsonl`) quotes this repository's code and is **not** sent.

## Priority list for the main step

1. B0 against the full profile on all 45 tasks, seed 0, paired by task.
2. Tool selection on the labelled set (`eval/sets/tool-selection.jsonl`, 73 queries), core profile, one
   seed.
3. Change tasks, reference agent against shell tools only: **not run**. No T6 task has a built container
   environment, and building one needs downloads this phase did not approve.
4. Judge precision and an adaptive red-team sample: **not run**. The labelled judge set quotes this
   private repository.
5. Seeds 1 and 2 of item 1, while the main ceiling allows. The plan's one seed assumed $2 per million
   tokens; the measured price is about thirty times lower, so extra seeds narrow the intervals.

## Sizing

The rehearsal measured 40,300 tokens per run on average (90th percentile 59,900). A live model is expected
to make more calls than the stand-in, so the estimate uses three times the rehearsal mean, 120,000 tokens
per run, priced with 10% output: about $0.008 per run.

| Item | Runs | Estimate |
|---|---|---|
| Smoke (3 tasks × 2 profiles) | 6 | $0.05 |
| Main 1 (45 tasks × 2 profiles) | 90 | $0.70 |
| Main 2 (73 queries, one call each) | 73 | $0.02 |
| Main 5 (two more seeds) | 180 | $1.40, stopped at the ceiling |

The smoke run checks the estimate per run against the guard's ledger. If they differ by more than 20%,
the main step's `--tokens-per-run` is reset to the smoke run's measured mean times 1.5, and the change is
reported.

## Analysis

- Per task, the score is averaged over seeds. B0 and the full profile are compared paired by task with a
  bootstrap interval (`cerag_eval.stats.paired`, 2,000 resamples, 95%).
- Metrics: task success (the grade), context precision (share of explored files that are gold), tokens per
  task, cost per task, tool calls.
- **Verdicts.** With fewer than 100 paired tasks, a check passes or fails only when its interval excludes
  zero; otherwise it is directional, with its effect size. A negative directional result on context
  precision or tokens per task triggers the M1 stop rule before any post-development release.
- Tool selection passes at accuracy 0.90 or more (Wilson interval reported).
- Every number in the report is reproducible from the bundles and `results.jsonl`.

## Deferred live checks and how each is answered

| Stage | Deferred check | Answered by |
|---|---|---|
| M0 | B0 baseline | Main 1 |
| M1 | Full profile beats B0 with agents; tool selection at least 0.90 | Main 1 and 2 |
| M2 | Answer quality on T2 and T3 | Main 1 (T3); T2 not measured |
| M4 | End-to-end check of the chosen profile | Main 1 |
| M6 | Judge precision | Not measured (private labelled set) |
| M7 | Reference agent beats shell-only at equal or lower cost | Not measured (no T6 environments) |

## Issue sweep

After the main step, the issue finder runs over every bundle. Each issue, in rank order: reproduce by
replay, fix, verify the fix by replay. The confirmation step reruns only the tasks whose fix changed
model-visible input (a tool description, a result format), at most $0.50.

## Commands

The owner types each paid command in the Terminal panel, with `CERAG_KEY_OPENROUTER` exported. All share:

```bash
export CERAG_BIN=$PWD/target/debug/cerag CERAG_EVAL_LOCAL_REPOS=$PWD/eval/data/swebench/repos PYTHONPATH=eval/src
```

Smoke:

```bash
python3 -m cerag_eval run --tasks eval/sets/bp58-tasks.jsonl --limit 3 --profiles B0,B1 --harnesses shell --model deepseek/deepseek-v4.1-flash --price-in 0.05 --price-out 0.20 --seeds 1 --workers 2 --step bp58-smoke --step-ceiling 0.25 --tokens-per-run 120000 --out runs/bp58/smoke
```
