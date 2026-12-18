# BP-58: live evaluation and issue sweep

| Record | What it holds |
|---|---|
| [run-plan.md](run-plan.md) | The plan, registered before the smoke run: budget, model, tasks, what is sent, analysis rules |
| [rehearsal.md](rehearsal.md) | Step 0 on the scripted model: sizing, and proof that the bundles explain every failure |
| [smoke.md](smoke.md) | Step 1: the price and estimate checks, and the first live failure |
| [report.md](report.md) | The live report: B0 against the full profile, confirmation, tool selection, retrieval by layer |
| [issue-sweep.md](issue-sweep.md) | The ranked issue list, the fix log and the replay evidence |
| [go-or-stop.md](go-or-stop.md) | A verdict for each deferred live check of M0 to M9, and the decision |
| [toolsel.md](toolsel.md) | Tool selection on the labelled set |
| [confirm-tasks.jsonl](confirm-tasks.jsonl) | The 27 tasks whose model-visible input the fixes changed |
| `main/` | Graded rows, provider-billed costs and issue lists of each live pass; the replay of the fixes; reports and cost-quality plots |
| `layers/` | Recorded searches replayed under each search layer |

The task set is [eval/sets/bp58-tasks.jsonl](../../../eval/sets/bp58-tasks.jsonl), built by
`cerag_eval.public_tasks`. Run bundles stay under `runs/bp58/`, which is not committed.
