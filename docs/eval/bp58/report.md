# BP-58 live report

The finished system against a live model, once, inside the development budget. Model
`deepseek/deepseek-v4.1-flash` through OpenRouter; the in-house shell harness; 45 public tasks from
pytest, pylint and requests (29 T1 issue localisations, 16 T3 impact sets). B0 is shell tools; the full
profile is CERAG's core tools, with no model attached to CERAG. The plan was registered before the smoke
run: [run-plan.md](run-plan.md). The verdicts are in [go-or-stop.md](go-or-stop.md).

## Steps and spend

| Step | What ran | Runs | Billed by OpenRouter |
|---|---|---|---|
| 0. Rehearsal | The whole run on the scripted stand-in model ([rehearsal.md](rehearsal.md)) | 90 | $0 |
| 1. Smoke | 3 tasks × 2 profiles ([smoke.md](smoke.md)) | 6 | $0.021 |
| 2. Main, item 1 | 45 tasks × 2 profiles, seed 0 | 90 | $0.698 |
| 2. Main, item 2 | Tool selection, 73 labelled queries (39 fit the core profile) | 73 calls | $0.008 |
| 2b. Issue sweep | Fixes verified by replay ([issue-sweep.md](issue-sweep.md)) | 0 | $0 |
| 3. Confirmation | The 27 tasks whose model-visible input the fixes changed, full profile | 27 | $0.264 |
| 2. Main, item 5 | 45 tasks × 2 profiles, seed 1, on the fixed system | 90 | $0.678 |
| **Total** | | | **$1.67** of the $3 cap |

The ledger (`~/.cerag/ledger.json`) holds the provider-billed figures: each step's guard entries plus one
adjustment entry naming the reason. The development total is $3.52 of $20; it includes a correction
of BP-56 ($0.022 recorded, $0.032 at the real price).

## B0 against the full profile

Seed 1 is the comparison of record: it ran after the sweep's fixes, with the same harness for both
profiles. Seed 0 ran before the fixes; it is reported, not averaged in, because the system changed
between the seeds.

**Seed 1, fixed system, 45 tasks**

| | B0 | Full profile | Full − B0, 95% interval | Reading |
|---|---|---|---|---|
| Success, all | 0.869 | 0.896 | +0.027 [−0.046, +0.110] | directional |
| T1 file hit at 5 (29) | 0.966 | 1.000 | +0.034 [0.000, +0.103] | directional |
| T3 F1 (16) | 0.694 | 0.708 | +0.014 [−0.161, +0.197] | directional |
| Context precision | 0.335 | 0.500 | **+0.165 [+0.086, +0.240]** | passed |
| Tokens per task | 122,000 | 151,500 | **+29,500 [+9,100, +51,600]** | failed (worse) |
| Tokens without tool definitions | | | +5,800 [−13,800, +25,900] | directional |
| Cost per task | $0.0092 | $0.0110 | +$0.0018 [+$0.0005, +$0.0031] | failed (worse) |
| Tool calls per task | 18.1 | 17.9 | | |

**Seed 0, before the fixes, 45 tasks**

| | B0 | Full profile | Full − B0, 95% interval |
|---|---|---|---|
| Success | 0.733 | 0.716 | −0.017 [−0.190, +0.141] |
| Context precision | 0.361 | 0.519 | +0.158 [+0.091, +0.229] |
| Tokens per task | 134,400 | 145,100 | +10,600 [−18,100, +40,200] |

Seed 0's full profile lost four requests issues to harness faults: two runs spent their budget with no
answer, and two answers were cut off. With the fixes, seed 1 solved all six.

**Where the extra tokens go.** Tool definitions: the core profile sends about 2,830 tokens of them with
every model request, B0 about 250. Over 9.3 requests per task that is about 24,000 tokens. Tool results
add about 2,900 tokens per task (17,200 against 14,300), and the full profile makes no more calls.
About 85% of input tokens are cache reads under both profiles, so the cost difference is small, but it is
there.

Standard tables, slices and the cost-quality plot: [main/s1/report.md](main/s1/report.md) (seed 1) and
[main/report.md](main/report.md) (seed 0).

## Confirmation of the sweep's fixes

The full profile on the 27 tasks whose model-visible input the fixes changed, before (seed 0) and after:

| | Before | After | After − before, 95% interval |
|---|---|---|---|
| Success, 27 tasks | 0.749 | 0.885 | **+0.137 [+0.044, +0.247]** |
| T1 (13) | 0.923 | 1.000 | +0.077 [0.000, +0.231] |
| T3 (14) | 0.586 | 0.779 | **+0.192 [+0.062, +0.345]** |
| Context precision | 0.537 | 0.538 | +0.001 [−0.093, +0.094] |

One of the 27 runs failed, and its cause is attributed.

## Tool selection

76.9% [61.7%, 87.4%] of 39 queries; the bar is 90% (TOOL-002). Argument agreement 75%.

| Expected | Chosen correctly | Chosen instead |
|---|---|---|
| repo_map, tree, symbol | 12 of 12 | — |
| search | 7 of 9 | symbol, open |
| outline | 2 of 3 | search |
| open | 3 of 5 | symbol, repo_map |
| references | 3 of 4 | symbol |
| history | 3 of 6 | search ×2, repo_map |

The full list of misses: [toolsel.md](toolsel.md).

## Retrieval by layer (replay, no model calls)

Seed 1's full-profile runs made 401 searches: 207 left the mode to the router (`auto`), and the model
chose one for the rest (`literal` 101, `regex` 83, a few others). `cerag_eval replay --mode retrieval`
sent the same retrieval calls again with the mode forced to each layer, at no cost, and graded the results against the gold files: recall is the share of a run's gold files found in
the top 10 of any of its calls, and MRR is the mean reciprocal rank of the first gold file per call.
These figures are for the 45 runs and the queries the model actually wrote ([layers/](layers/)).

| Search mode | Gold recall at 10 | MRR | Result tokens, all runs |
|---|---|---|---|
| As recorded (the model's own modes) | 0.978 | 0.456 | 599,000 |
| `auto` | 0.972 | 0.444 | 668,000 |
| `literal` | 0.978 | 0.414 | 415,000 |
| `ranked` | **0.994** | **0.466** | 1,030,000 |
| `symbol` | 0.656 | 0.249 | 187,000 |

Ranked search finds the most gold files with the best first rank, but returns 1.7 times the tokens.
Literal search keeps the same recall for 31% fewer tokens, at a lower MRR. Routing every call through
`auto` would lose a little against the model's own choices (recall 0.972 against 0.978) and cost 12% more
tokens; symbol search alone misses a third of the gold files, as expected for free-text queries. Semantic and hybrid modes need an embedding model, which the full
profile does not attach (BP-31), so they were not replayed.

## Issues

The issue finder attributed every failed run: 23 of 23 on seed 0, 1 of 1 in the confirmation and 9 of 9
on seed 1. The ranked lists are in `main/issues-*.md`; the sweep, its fixes and their replay evidence are in
[issue-sweep.md](issue-sweep.md).

| Seed 1 class | Failed runs | Runs |
|---|---|---|
| wrong route | 4 | 14 |
| answer cut off | 4 | 4 |
| loop | 3 | 27 |
| slow stage | 3 | 27 |
| budget exhausted | 3 | 12 |
| unused evidence | 2 | 2 |
| wrong answer with evidence | 2 | 2 |
| format miss | 1 | 1 |
| tool error | 0 | 11 |

A run can carry several classes. After the fixes, B0 and the full profile fail in the same ways: the model
spends its output cap on hidden reasoning twice in a row, or loops on cut result pages.

## Limits

- One model, one harness, 45 tasks in Python from three repositories, two seeds of which only one ran on
  the fixed system. The intervals are wide; most results are directional.
- T1 gold is the file the reference fix changed, graded as a file hit in the top five. It does not check
  the line.
- T3 tasks were mined from commits that change a signature; gold is every Python file the commit changed,
  which includes edits unrelated to the signature.
- T2, judge precision (M6) and change tasks (M7) were not measured.
- The latency figures in the issue lists come from a debug build.

## Reproducing

Commands are in [run-plan.md](run-plan.md) and the step records. Each run directory under `runs/bp58/`
holds its bundles; `results-*.jsonl` here keep the graded rows, and `python3 -m cerag_eval issues RUN`
rebuilds the issue lists.
