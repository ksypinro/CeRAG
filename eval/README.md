# cerag-eval

The evaluation harness (`implementation-plan.md`, BP-04). It measures coding agents on your own
repositories, so that every later layer of CERAG is judged against a baseline instead of intuition.

Standard library only; Python 3.12 or newer. Install `ripgrep` for faster searches (a pure-Python
fallback is used without it). Docker is needed for code-change (T6) tasks.

```bash
export PYTHONPATH=eval/src
python3 -m cerag_eval --help
```

## Workflow

1. **Mine tasks** from merged pull requests that close an issue and change tests, merged after the
   training cutoff of every model you will evaluate:

   ```bash
   python3 -m cerag_eval mine --repo github.com/OWNER/NAME --after 2026-06-01 --out tasks/NAME
   ```

   This writes `candidates.jsonl` and `t1.jsonl` (localisation tasks: find the code that had to change).

2. **Validate code-change tasks** by running tests in a container: tests added by the pull request must
   fail on the base code and pass with the fix.

   ```bash
   echo '{"image": "python:3.12-slim", "install": "pip install -e .[test]",
          "test": "python -m pytest -q --junitxml=/tmp/junit.xml {tests}"}' > env.json
   python3 -m cerag_eval validate-t6 --candidates tasks/NAME/candidates.jsonl --env env.json --out tasks/NAME/t6.jsonl
   ```

3. **Add hand-written tasks** for explanation (T2, with a rubric) and impact analysis (T3) in the same
   JSONL format, then check every file:

   ```bash
   python3 -m cerag_eval check tasks/NAME/*.jsonl
   ```

4. **Run** profiles and harnesses. Each run gets a workspace holding only the base snapshot, so later
   commits (including the fix) are never visible.

   ```bash
   export ANTHROPIC_API_KEY=...           # for the in-house shell harness and the T2 judge
   python3 -m cerag_eval run --tasks tasks/NAME/t1.jsonl \
       --profiles B0,B0-LC --harnesses shell,claude-code,codex \
       --model MODEL --judge-model MODEL --price-in 3 --price-out 15 \
       --seeds 3 --workers 4 --out runs/baseline-1
   ```

5. **Report**:

   ```bash
   python3 -m cerag_eval report --runs runs/baseline-1 --title "Baseline B0"
   ```

   `runs/baseline-1/report.md` has success with 95% bootstrap intervals, context recall and precision,
   tool calls, tokens and cost per configuration; paired comparisons against B0 with the minimum
   detectable effect; slices by class and strata; shortcut flags to review; and `cost_quality.svg`.

6. **Review validity** with `docs/eval/validity-review-template.md` before using a task set as a gate.

## Profiles and harnesses

| Profile | What the agent gets |
|---|---|
| B0 | Shell-style tools only: list files, search (ripgrep), read files |
| B0-LC | No tools; as much of the repository as fits the context budget in the prompt |
| B1 | CERAG's eight core tools through `cerag mcp` (search, symbol, references, outline, open, tree, repo map, history); the workspace is indexed first. Needs the `cerag` binary (`CERAG_BIN` or the PATH) |

| Harness | How it runs | Classes |
|---|---|---|
| `shell` | In-house tool loop over the Anthropic Messages API; T6 commands run in a container with no network | T1 to T6 |
| `claude-code` | `claude -p` with read-only tools, no project settings, hooks or MCP servers | T1 to T5 |
| `codex` | `codex exec` with the read-only sandbox | T1 to T5 |

External CLIs never run code-change tasks: those need the CERAG sandbox (BP-36, BP-37).

For B1, the in-house harness speaks MCP to `cerag mcp`, and Claude Code gets CERAG as its only MCP server
with only CERAG's tools allowed. Codex gets CERAG as an MCP server too, but its shell cannot be removed,
so B1 on Codex means CERAG plus a read-only shell. Indexes go in a CERAG home beside the workspaces,
never inside one, and runs never use a daemon.

## The M1 gate (BP-13)

```bash
# 1. B0 and B1 on the private set, T1 to T3, three harnesses (paid: see docs/eval/m1-gate.md)
python3 -m cerag_eval run --tasks tasks/*/t1.jsonl tasks/*/t2.jsonl tasks/*/t3.jsonl \
    --profiles B0,B1 --harnesses shell,claude-code,codex --model MODEL --judge-model MODEL \
    --price-in 3 --price-out 15 --seeds 3 --workers 4 --out runs/m1
# 2. Tool selection on the labelled set, three harnesses
python3 -m cerag_eval toolsel --harnesses shell,claude-code,codex --model MODEL --repo PATH --out runs/m1-toolsel
# 3. Failure attribution: review a sample by hand, then report
python3 -m cerag_eval review --runs runs/m1        # fill in runs/m1/review.csv
python3 -m cerag_eval report --runs runs/m1 --title "M1: B0 against B1"
# 4. The verdict and the record for the gate review
python3 -m cerag_eval gate --runs runs/m1 --toolsel runs/m1-toolsel
```

`gate` exits 0 for GO, 3 for STOP, 4 for INCONCLUSIVE and 5 when B0 and B1 have not both run. Rules
are in `docs/eval/m1-gate.md`.

**Tuning descriptions** (TOOL-002). Put candidate descriptions in a JSON object of tool name to
description, then compare them on the shell harness without changing the pinned manifest:

```bash
python3 -m cerag_eval toolsel --model MODEL --descriptions variants/v2.json --seeds 3 --out runs/toolsel-v2
```

Carry the winner into `crates/cerag-tools` with a new `TOOLS_VERSION`; the manifest test then pins it.

## Graders and metrics

| Class | Score |
|---|---|
| T1, T4, T5 | 1 if a gold file is in the top 5 locations (line-level overlap also reported) |
| T2 | Fraction of rubric facts a judge finds, zero if any citation is invalid |
| T3 | F1 of predicted affected files |
| T6 | 1 if every fail-to-pass test passes and no pass-to-pass test breaks |

Context metrics compare files the agent opened (explored) and cited (used) with the gold files. For B1,
`open` counts as opening a file; search results do not, as for B0's `search`. The shortcut detector flags
network access, Git history access and reads outside the workspace.

**Failure attribution** (EVAL-005). Each run that scores below 0.5 gets one primary cause:
- **retrieval miss**: no gold file was opened;
- **retrieved but not used**: a gold file was opened but not cited;
- **wrong reasoning**: a gold file was cited and the answer was still wrong;
- **edit failure**: the tests of a T6 task failed;
- **environment failure**: the harness or grader failed.

`verification false negative` and `flawed task` come only from manual review, in `review.csv`. Reviewed
causes override automatic ones, and the report shows how often they agreed.

## Tests

```bash
PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests                 # everything but Docker
# B1 tests run against target/debug/cerag, CERAG_BIN or cerag on the PATH, and are skipped without one
CERAG_EVAL_DOCKER=1 PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests -p "test_env_docker.py"
```
