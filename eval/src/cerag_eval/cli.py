"""Command line for the evaluation harness.

    python -m cerag_eval mine        --repo github.com/OWNER/NAME --after 2026-06-01 --out DIR
    python -m cerag_eval validate-t6 --candidates DIR/candidates.jsonl --env ENV.json --out DIR/t6.jsonl
    python -m cerag_eval check       TASKS.jsonl ...
    python -m cerag_eval run         --tasks TASKS.jsonl ... --profiles B0,B0-LC --harnesses shell,claude-code \
                                     --model MODEL --seeds 3 --out runs/NAME
    python -m cerag_eval report      --runs runs/NAME
    python -m cerag_eval toolsel     --harnesses shell,claude-code,codex --model MODEL --repo DIR --out DIR
    python -m cerag_eval review      --runs runs/NAME        (failure-attribution sample for manual review)
    python -m cerag_eval gate        --runs runs/NAME --toolsel DIR
"""

from __future__ import annotations

import argparse
import json
import secrets
import sys
from collections import Counter
from pathlib import Path

from . import attribution, gate, toolsel
from . import env as envmod
from . import miner
from .adapters import ClaudeCodeAdapter, CodexAdapter, ShellHarnessAdapter
from .model import AnthropicClient, Prices
from .profiles import PROFILES
from .report import write_report
from .runner import RunSpec, run
from .tasks import Environment, TaskRecordError, load_tasks, read_jsonl, write_jsonl
from .workspace import apply_patch, diff, mirror, snapshot


def cmd_mine(a: argparse.Namespace) -> int:
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    cands = miner.mine(a.repo, a.after, limit=a.limit)
    m = mirror(a.repo)
    t1 = []
    for c in cands:
        task = miner.localisation_task(c, diff(m, c.base_commit, c.merge_commit), f"CERAG-EVAL-CANARY-{secrets.token_hex(4)}")
        if task:
            t1.append(task)
    write_jsonl(out / "candidates.jsonl", (c.to_dict() for c in cands))
    write_jsonl(out / "t1.jsonl", t1)
    print(f"{len(cands)} candidates, {len(t1)} T1 localisation tasks written to {out}")
    return 0


def cmd_validate_t6(a: argparse.Namespace) -> int:
    environment = Environment.from_dict(json.loads(Path(a.env).read_text()))
    work = Path(a.work)
    records, rejected = [], Counter()
    for c in read_jsonl(a.candidates):
        m = mirror(c["repo"])
        code_patch, test_patch = miner.split_patch(diff(m, c["base_commit"], c["merge_commit"]))
        try:
            base_ws = snapshot(m, c["base_commit"], work / f"{c['number']}-base")
            apply_patch(base_ws, test_patch)
            fixed_ws = snapshot(m, c["base_commit"], work / f"{c['number']}-fixed")
            apply_patch(fixed_ws, test_patch + code_patch)
            tag = envmod.build_image(environment, base_ws)
            before = envmod.run_tests(tag, environment, base_ws)
            after = envmod.run_tests(tag, environment, fixed_ws)
        except Exception as e:  # noqa: BLE001 - report and continue with the next candidate
            rejected[type(e).__name__] += 1
            print(f"#{c['number']}: {e}", file=sys.stderr)
            continue
        f2p, p2p = envmod.split_tests(before, after)
        if not f2p:
            rejected["no fail-to-pass tests"] += 1
            continue
        records.append({
            "id": f"t6-{c['repo'].split('/')[-1]}-{c['number']}", "class": "T6", "repo": c["repo"],
            "base_commit": c["base_commit"], "task": f"{c['issue_title']}\n\n{c['issue_body']}".strip(),
            "tests": {"fail_to_pass": f2p, "pass_to_pass": p2p, "test_patch": test_patch, "hidden_from_agent": True},
            "environment": {"image": environment.image, "install": environment.install, "test": environment.test,
                            "junit": environment.junit},
            "created_from": {"pull_request": c["number"], "url": c["url"], "merged_at": c["merged_at"],
                             "merge_commit": c["merge_commit"]},
            "canary": f"CERAG-EVAL-CANARY-{secrets.token_hex(4)}",
        })
    write_jsonl(a.out, records)
    print(f"{len(records)} T6 tasks written to {a.out}; rejected: {dict(rejected) or 'none'}")
    return 0


def cmd_check(a: argparse.Namespace) -> int:
    try:
        tasks = load_tasks(a.tasks)
    except TaskRecordError as e:
        print(f"invalid: {e}", file=sys.stderr)
        return 1
    counts = Counter(t.task_class for t in tasks)
    print(f"{len(tasks)} valid tasks: " + ", ".join(f"{k} {v}" for k, v in sorted(counts.items())))
    return 0


def cmd_run(a: argparse.Namespace) -> int:
    tasks = load_tasks(a.tasks)
    if a.classes:
        tasks = [t for t in tasks if t.task_class in a.classes.split(",")]
    if a.limit:
        tasks = tasks[: a.limit]
    prices = Prices(a.price_in, a.price_out)
    adapters = {}
    for h in a.harnesses.split(","):
        if h == "shell":
            if not a.model:
                print("--model is required for the shell harness", file=sys.stderr)
                return 2
            adapters[h] = ShellHarnessAdapter(AnthropicClient(a.model), prices=prices,
                                              long_context_tokens=a.long_context_tokens, docker_image=a.t6_image,
                                              descriptions=_descriptions(a.descriptions))
        elif h == "claude-code":
            adapters[h] = ClaudeCodeAdapter(model=a.cli_model, prices=prices)
        elif h == "codex":
            adapters[h] = CodexAdapter(model=a.cli_model, prices=prices)
        else:
            print(f"unknown harness {h}", file=sys.stderr)
            return 2
    profiles = a.profiles.split(",")
    for p in profiles:
        if p not in PROFILES:
            print(f"unknown profile {p}; known: {', '.join(PROFILES)}", file=sys.stderr)
            return 2
    judge = AnthropicClient(a.judge_model) if a.judge_model else None
    out = run(RunSpec(tasks=tasks, profiles=profiles, adapters=adapters, seeds=a.seeds, out_dir=Path(a.out),
                      judge=judge, workers=a.workers))
    print(f"results: {out}")
    return 0


def cmd_report(a: argparse.Namespace) -> int:
    runs = Path(a.runs)
    rows = list(read_jsonl(runs / "results.jsonl"))
    path = write_report(rows, runs, baseline=a.baseline, title=a.title)
    print(f"report: {path}")
    return 0


def _descriptions(path: str | None) -> dict[str, str] | None:
    """Description variants for tuning: a JSON object of operation name to description."""
    if not path:
        return None
    d = json.loads(Path(path).read_text())
    if not isinstance(d, dict) or not all(isinstance(v, str) for v in d.values()):
        raise SystemExit(f"{path}: expected a JSON object of tool name to description")
    return d


def cmd_toolsel(a: argparse.Namespace) -> int:
    items = toolsel.load_set(a.set, a.profile)
    selectors = {}
    for h in a.harnesses.split(","):
        if h == "shell":
            if not a.model:
                print("--model is required for the shell harness", file=sys.stderr)
                return 2
            selectors[h] = toolsel.shell_selector(AnthropicClient(a.model), Path(a.manifest), _descriptions(a.descriptions),
                                                  a.profile)
        elif h in ("claude-code", "codex"):
            if not a.repo:
                print(f"--repo is required for {h}: the CLI reaches CERAG over a real repository", file=sys.stderr)
                return 2
            selectors[h] = toolsel.cli_selector(h, Path(a.repo), a.cli_model)
        else:
            print(f"unknown harness {h}", file=sys.stderr)
            return 2
    choices = toolsel.evaluate(items, selectors, seeds=a.seeds, workers=a.workers,
                               variant=Path(a.descriptions).name if a.descriptions else None)
    path = toolsel.write(choices, Path(a.out))
    for h, r in toolsel.summary(choices).items():
        print(f"{h}: {r['accuracy']:.1%} [{r['low']:.1%}, {r['high']:.1%}] of {r['n']}")
    print(f"report: {path}")
    return 0


def cmd_review(a: argparse.Namespace) -> int:
    rows = list(read_jsonl(Path(a.runs) / "results.jsonl"))
    path = attribution.review_sample(rows, Path(a.runs), per_config=a.per_config)
    print(f"review sample: {path}; fill in reviewed_cause ({', '.join(attribution.CAUSES)}), then run report")
    return 0


def cmd_gate(a: argparse.Namespace) -> int:
    rows = list(read_jsonl(Path(a.runs) / "results.jsonl")) if (Path(a.runs) / "results.jsonl").exists() else []
    ts = None
    if a.toolsel:
        ts = json.loads((Path(a.toolsel) / "toolsel-summary.json").read_text())
    g = gate.evaluate(rows, ts, baseline=a.baseline, candidate=a.candidate, margin=a.margin, min_tasks=a.min_tasks,
                      required_harnesses=a.harnesses)
    path = gate.write(g, Path(a.out or a.runs))
    print(f"verdict: {g.verdict}")
    for r in g.reasons:
        print(f"  - {r}")
    print(f"record: {path}")
    return {"GO": 0, "STOP": 3, "INCONCLUSIVE": 4, "not run": 5}.get(g.verdict, 5)


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="cerag_eval", description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = p.add_subparsers(dest="cmd", required=True)

    s = sub.add_parser("mine", help="mine task candidates from merged pull requests")
    s.add_argument("--repo", required=True)
    s.add_argument("--after", required=True, help="ISO date: only pull requests merged after it (model cutoff)")
    s.add_argument("--limit", type=int, default=200)
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_mine)

    s = sub.add_parser("validate-t6", help="run tests to turn candidates into T6 tasks")
    s.add_argument("--candidates", required=True)
    s.add_argument("--env", required=True, help="JSON: {image, install, test, junit}; test may use {tests}")
    s.add_argument("--work", default=".cerag-eval-work")
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_validate_t6)

    s = sub.add_parser("check", help="validate task files")
    s.add_argument("tasks", nargs="+")
    s.set_defaults(fn=cmd_check)

    s = sub.add_parser("run", help="run agents on tasks")
    s.add_argument("--tasks", nargs="+", required=True)
    s.add_argument("--profiles", default="B0")
    s.add_argument("--harnesses", default="shell")
    s.add_argument("--model", help="model for the shell harness (Anthropic Messages API)")
    s.add_argument("--cli-model", help="model passed to external CLIs; their default when omitted")
    s.add_argument("--judge-model", help="model for the T2 rubric judge")
    s.add_argument("--price-in", type=float, help="USD per million input tokens")
    s.add_argument("--price-out", type=float, help="USD per million output tokens")
    s.add_argument("--seeds", type=int, default=1)
    s.add_argument("--workers", type=int, default=1)
    s.add_argument("--classes", help="comma-separated task classes to run")
    s.add_argument("--limit", type=int)
    s.add_argument("--long-context-tokens", type=int, default=120_000)
    s.add_argument("--t6-image", help="container image for T6 commands in the shell harness")
    s.add_argument("--descriptions", help="JSON of tool name to description: B1 description variants (shell harness)")
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_run)

    s = sub.add_parser("report", help="write report.md and cost_quality.svg for a run directory")
    s.add_argument("--runs", required=True)
    s.add_argument("--baseline", default="B0")
    s.add_argument("--title", default="Evaluation report")
    s.set_defaults(fn=cmd_report)

    s = sub.add_parser("toolsel", help="tool-selection accuracy for CERAG's core tools (TOOL-002)")
    s.add_argument("--set", default="eval/sets/tool-selection.jsonl")
    s.add_argument("--harnesses", default="shell")
    s.add_argument("--model", help="model for the shell harness (Anthropic Messages API)")
    s.add_argument("--cli-model", help="model passed to external CLIs; their default when omitted")
    s.add_argument("--repo", help="repository the external CLIs reach CERAG over (indexed first)")
    s.add_argument("--manifest", default="docs/tools/manifest.json", help="pinned tool definitions (shell harness)")
    s.add_argument("--descriptions", help="JSON of tool name to description: a variant to evaluate (shell harness)")
    s.add_argument("--profile", default="core", choices=["core", "full"],
                   help="tool profile offered; items for tools outside it are skipped (the M1 gate uses core)")
    s.add_argument("--seeds", type=int, default=1)
    s.add_argument("--workers", type=int, default=4)
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_toolsel)

    s = sub.add_parser("review", help="write a failure-attribution sample for manual review (EVAL-005)")
    s.add_argument("--runs", required=True)
    s.add_argument("--per-config", type=int, default=10)
    s.set_defaults(fn=cmd_review)

    s = sub.add_parser("gate", help="evaluate the M1 go-or-stop gate and write the record")
    s.add_argument("--runs", required=True, help="run directory with B0 and B1 results")
    s.add_argument("--toolsel", help="toolsel output directory")
    s.add_argument("--baseline", default="B0")
    s.add_argument("--candidate", default="B1")
    s.add_argument("--margin", type=float, default=0.05, help="non-inferiority margin for task success")
    s.add_argument("--min-tasks", type=int, default=100, help="shared tasks needed per harness")
    s.add_argument("--harnesses", type=int, default=3, help="harnesses that must pass")
    s.add_argument("--out", help="where to write gate.md (default: the run directory)")
    s.set_defaults(fn=cmd_gate)

    a = p.parse_args(argv)
    return a.fn(a)


if __name__ == "__main__":
    sys.exit(main())
