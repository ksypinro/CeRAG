# BP-58 step 2b: issue sweep

The issue finder read all 90 bundles of the main run's first pass (seed 0). Each issue, in rank order, was
reproduced from its bundle, fixed or explained, and checked: by replay where the fix is inside CERAG, and
by test (then the confirmation step) where the fix changes what the model sees.

## Ranked issues, after the finder's own fixes

| Rank | Class | Failed runs | Runs | Cause | Status |
|---|---|---|---|---|---|
| 1 | budget exhausted | 14 | 14 | The agent kept calling tools after its budget (10 calls for T1, 40 for T3); the harness then ended the run with no answer. 7 B0, 7 full profile | **Fixed** (harness) |
| 2 | loop | 8 | 27 | Results were cut to the page and the agent never followed the cursor | Model behaviour; not fixed |
| 3 | wrong route | 6 | 22 | Almost all are the `paths` bug below: a plain directory filter matched nothing, so the search was empty on every route | **Fixed** (CERAG) |
| 4 | slow stage | 5 | 23 | `search` over its 300 ms objective on the first calls; debug build, cold page cache | Not a live-quality issue |
| 5 | format miss | 5 | 5 | A correct answer in prose without the final JSON object, so the grader read nothing | **Fixed** (harness) |
| 6 | unused evidence | 5 | 5 | The agent saw a gold file and did not cite it; four are T3 answers with partial credit | Model behaviour; not fixed |
| 7 | tool error | 2 | 14 | `tree` with `path: "."`; `search` with the commit from a citation as `ref`; `references` with a bare name | **Fixed** two (CERAG); bare names not changed |
| 8 | answer cut off | 2 | 2 | Two turns in a row spent the whole output cap on hidden reasoning | The harness asks once; left at that |

Every failed run has an attributed cause (0 unattributed). The bundles and the finder's report are in
[main/issues-s0.md](main/issues-s0.md).

## Fixes in CERAG, verified by replay

| Fix | Before | After | Test |
|---|---|---|---|
| A plain path in `search` `paths` and in `symbol` `path` matches that path and everything under it; `./x` and `x/` mean `x` | `paths: ["tests"]` matched nothing; only `tests/**` worked. 67 recorded searches came back empty | They return the directory's matches | `agent_shaped_paths_roots_and_refs_are_understood` |
| `tree` reads `.`, `./src` and `src/` | `path: "."` was `not_found` | The root | same test |
| `ref` accepts a commit, full or abbreviated as citations show it, and a branch, when a published generation was built at that commit | Only published names (`HEAD`) worked; the commit in every citation was refused | Served by that generation; an unknown commit is still refused | same test |
| `cerag replay` defaults to the workspace the bundle's manifest records | It replayed against the current directory, so every call differed | The run's own workspace | `replay.rs` |

**Replay of all 45 full-profile runs on the fixed build** ([main/replay-tools.json](main/replay-tools.json)):
733 recorded tool calls, 659 identical, 74 different. Every difference is one of the fixes: 67 searches
with a `paths` filter (64 changed results, 3 that failed now succeed) and 4 `tree` calls that now
succeed. In 11 of them the new results include a gold file. No other call changed.

## Fixes in the harness and the issue finder, verified by test

| Fix | Why | Test |
|---|---|---|
| When the tool budget is spent with no answer, one last turn asks for the answer | 14 runs ended empty | `BudgetTests` |
| When a final answer lacks its JSON object, the harness asks once for it | 5 correct answers scored 0 | `FormatTests` |
| Finder: the harness's own "budget exhausted" refusals are not tool errors | They were most of the 72 runs with "tool errors" | rerun of the finder |
| Finder: *format miss* class; a run with no answer is blamed on its budget, not on unused evidence | 14 runs were blamed on unused evidence that never answered | `test_format_miss_…`, `test_a_run_that_never_answered_…` |
| Price table: DeepSeek output $0.48, not $0.199 | Found by the smoke run's price check | ledger adjustments |

The harness fixes change what the model sees, so replay cannot verify them. The confirmation step reruns
the 27 tasks whose model-visible input changed ([confirm-tasks.jsonl](confirm-tasks.jsonl)).

## Not fixed

- **Loop.** The agent leaves cut results unread instead of following the cursor or narrowing the query.
  The tool already says how many results it left out and gives a cursor.
- **Unused evidence** (5 runs). The agent opened the right file and chose others.
- **`references` with a bare name** (`teardown_exact`). The error says ids come from `symbol`, `outline`
  or `search`; resolving a unique bare name is a reasonable follow-up, not done here.
- **Slow first searches.** Measured on a debug build; the latency objectives apply to release builds.

## Ledger corrections

The guard prices every input token at the uncached rate, so it overstates each run; after each pass the
ledger was set to what OpenRouter billed, with an adjustment entry naming the reason.

| Step | Recorded | Billed or repriced | Correction |
|---|---|---|---|
| `bp58-smoke` | $0.018270 | $0.021228 (OpenRouter's report) | +$0.002955 |
| `bp56` | $0.02202 | $0.03157 (each call repriced at $0.48 output) | +$0.00955 |
| `bp58-main`, seed 0 | $0.922 | $0.698 (OpenRouter's report) | −$0.224 |
| `bp58-confirmation` | $0.380 | $0.264 | −$0.116 |
| `bp58-main`, seed 1 | $0.911 | $0.678 | −$0.233 |
