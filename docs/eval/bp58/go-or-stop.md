# BP-58 go-or-stop record: the deferred live checks of M0 to M9

Each check is passed, failed, directional or not measured. With fewer than 100 paired tasks, a check
passes or fails only when its 95% interval excludes zero; otherwise it is directional, with its effect
size ([run plan](run-plan.md)). The numbers come from the [live report](report.md). The comparison of
record is seed 1, run on the fixed system.

## Verdicts

| Stage | Deferred live check | Verdict | Evidence |
|---|---|---|---|
| M0 | B0 baseline | **Passed (measured)** | B0 with the in-house shell harness: success 0.869 on 45 public tasks (T1 0.966, T3 0.694), 122,000 tokens and $0.0092 per task |
| M1 | Full profile beats B0 with agents | **Failed** | Success +0.027 [−0.046, +0.110], directional. Context precision +0.165 [+0.086, +0.240], passed. Tokens per task +29,500 [+9,100, +51,600], **failed**. Cost per task +$0.0018 [+$0.0005, +$0.0031], failed |
| M1 | Tool selection at least 0.90 | **Failed** | 76.9% [61.7%, 87.4%] on the 39 labelled queries that fit the core profile. `history` chosen 3 of 6 times; `open` 3 of 5 |
| M2 | Answer quality on T2 and T3 | **T3 directional; T2 not measured** | T3 F1 +0.014 [−0.161, +0.197] against B0. The sweep's fixes raised the full profile's T3 F1 from 0.586 to 0.779 on 14 affected tasks (+0.192 [+0.062, +0.345]). T2 needs human-written rubrics |
| M3 | None at BP-58 (two weeks in hosted staging, post-development) | Not a BP-58 check | — |
| M4 | End-to-end check of the chosen profile | **Directional** | The chosen profile (lexical, symbol and graph; the semantic layer off, as BP-31 decided) ran 117 agent runs (two seeds and the confirmation) with no harness fault. Its quality against B0 is the M1 result above. The per-layer replay is in the report |
| M5 | None at BP-58 (release-stage gates with real developers) | Not a BP-58 check | — |
| M6 | Precision of the model-based judges | **Not measured** | The labelled judge set quotes this private repository's code, and only public data may be sent |
| M7 | Reference agent beats shell-only at equal or lower cost | **Not measured** | No T6 change task has a built container environment; building one needs downloads this phase did not approve |
| M8 | None at BP-58 (ranker training waits for its traces) | Not a BP-58 check | The traces now exist: 213 agent-run bundles under `runs/bp58/` |
| M9 | None at BP-58 (penetration test, write pilot) | Not a BP-58 check | — |

## Decision

**Stop before any post-development release.** M1 fails on tokens per task and on tool selection.
Under the plan's rule, a negative result on tokens per task triggers the M1 stop rule. The stage's
fallback is to investigate ranking, routing and output size first.

What the evidence says to fix first:

1. **Tool definitions.** The core profile sends about 2,830 tokens of tool definitions with every model
   request; B0 sends about 250. At 9.3 requests per task, that is about 24,000 of the 29,500 extra tokens.
   Tool results add about 2,900 tokens per task. Without the definitions, the difference is
   +5,800 [−13,800, +25,900], directional. Shorter descriptions and schemas are the cheapest fix, and
   they also shape tool selection.
2. **Tool selection.** The misses are history questions answered with `search` or `repo_map`, and
   follow-up reads ("the next page", "the body of that function") sent to `symbol` or `repo_map`
   instead of `open`. These descriptions are the ones to sharpen, measured offline on the labelled set
   first; a live recheck costs about $0.01.

What does not need to stop: context precision passes on both seeds, and success is level or better with
CERAG's tools once the harness faults are fixed. The four CERAG defects the run found are fixed and
verified by replay ([issue sweep](issue-sweep.md)).

## Exit criteria of BP-58

| Criterion | Result |
|---|---|
| The ledger total is at most $20 | $3.52 for all development; BP-58 $1.67 of its $3 cap (provider-billed) |
| Every failed run has an attributed cause | Yes: 23 of 23 (seed 0), 1 of 1 (confirmation), 9 of 9 (seed 1) |
| Every fixed issue has a passing replay | Yes for the four CERAG fixes (659 of 733 calls identical, every difference explained). The harness fixes change what the model sees: they are covered by tests and by the confirmation run |
| A verdict for each deferred live check of M0 to M9 | Yes, above |
