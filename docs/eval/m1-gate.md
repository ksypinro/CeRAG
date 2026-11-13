# M1 gate: go-or-stop record (BP-13)

**Status: NOT RUN.** The tooling is built and tested offline. The gate needs:
- **D12 pilot repositories**, for a private task set;
- **a model API key**;
- **an approved model budget.**

None of the three exists yet. No result below is a measurement.

## The rule

From the implementation plan (Stage M1):
- If B1 does not beat B0 on context precision and tokens per task at equal task success, stop before M2.
- Investigate tool presentation, ranking and output size with failure attribution, and fix them before
  adding the graph.
- Tool selection must reach at least 0.90 on each of three harnesses.

`python3 -m cerag_eval gate` applies it. The comparison is per harness, on T1 to T3, paired by task with
seeds averaged first, and every interval is a 95% bootstrap.

| Criterion | Passes | Fails |
|---|---|---|
| Context precision (files opened that are gold) | B1 − B0 interval above 0 | interval at or below 0 |
| Tokens per task (input plus output) | B1 − B0 interval below 0 | interval at or above 0 |
| Task success no worse | not significantly worse, and the point estimate within 5 points | significantly worse, or more than 5 points worse |
| Tool selection (labelled set, core profile) | accuracy at least 0.90 | below 0.90 |

- **Small samples.** A harness with fewer than 100 shared tasks is undecided on the paired criteria, so
  the gate is never passed on a small sample.
- **Verdicts:**
  - GO when every criterion passes on three harnesses;
  - STOP when any criterion fails;
  - INCONCLUSIVE otherwise.
- **Reading "no worse".** It is the plan's "at equal task success" made testable. With about 100 binary
  tasks, a formal 5-point non-inferiority test would fail even for identical profiles: the interval is
  about ±12 points. The record therefore also says whether the formal bound held.

## The runs

| Run | What | Size |
|---|---|---|
| B0 and B1 | T1 to T3 from the pilot repositories, three harnesses (in-house shell harness, Claude Code, Codex), three seeds | at least 100 tasks |
| Tool selection | `eval/sets/tool-selection.jsonl`, 32 core-profile queries, three harnesses, three seeds | 288 choices |
| Attribution review | `review.csv`, 10 failed runs per configuration, reviewed by a person | about 60 runs |

**Cost.** The plan budgets $3,000 to $8,000. Set prices with `--price-in` and `--price-out`, and run
`--limit 10` first. The report's cost per task then sizes the full run before it starts.

## Harness notes

- **Claude Code under B1** has only CERAG's MCP tools; its built-in Read, Grep, Glob and Bash are
  denied.
- **Codex under B1** keeps its read-only shell, which cannot be removed, so its B1 is CERAG plus a
  shell. The tool-selection evaluation counts a first shell call as a miss.
- **B1 is read-only.** It runs T1 to T5. Code-change tasks need the CERAG sandbox (BP-36, BP-37).

## Tuned descriptions

Tuning runs on the shell harness with `toolsel --descriptions variants.json`, which compares wording
without changing the pinned manifest. The winner moves into `crates/cerag-tools` with a new
`TOOLS_VERSION`. None has been tuned yet: tuning needs model runs.

## Decision

| Field | Value |
|---|---|
| Date | |
| Reviewers | |
| Verdict from `gate` | not run |
| Decision (go, stop, rerun) | |
| Rationale | |
| Follow-ups | |
