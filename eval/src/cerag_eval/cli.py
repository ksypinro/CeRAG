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
    python -m cerag_eval issues      runs/NAME ...           (the issue finder over run bundles, BP-57)
    python -m cerag_eval replay      BUNDLE --mode tools|model|retrieval
    python -m cerag_eval ledger                              (the spend ledger and what is left under the cap)

A paid model is always called through the budget guard: `run` needs --price-in and --price-out, and
refuses any call that would pass the ledger's cap or the step's ceiling.
"""

from __future__ import annotations

import argparse
import json
import secrets
import sys
from collections import Counter
from pathlib import Path

from . import attribution, gate, issues, replay, support, toolsel
from . import env as envmod
from . import miner
from .adapters import ClaudeCodeAdapter, CodexAdapter, ShellHarnessAdapter
from .ledger import BudgetExceeded, BudgetGuard, GuardedClient, Ledger, PriceUnknown, estimate_run_usd
from .model import REHEARSAL, Prices, client_for
from .recorder import Bundle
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
    profiles = a.profiles.split(",")
    for p in profiles:
        if p not in PROFILES:
            print(f"unknown profile {p}; known: {', '.join(PROFILES)}", file=sys.stderr)
            return 2
    harnesses = a.harnesses.split(",")
    # The rehearsal model is free: its prices only price the estimate, and nothing reaches the ledger.
    rehearsal = a.model == REHEARSAL and not a.judge_model
    paid = not rehearsal and (bool(a.judge_model) or "shell" in harnesses)
    guard = None
    if paid:
        # Every paid call goes through the guard (implementation plan Section 1.5).
        if a.price_in is None or a.price_out is None:
            print("--price-in and --price-out are required: a paid call needs a price before it is sent",
                  file=sys.stderr)
            return 2
        ledger = Ledger(a.ledger)
        guard = BudgetGuard(ledger, prices, step=a.step, step_ceiling_usd=a.step_ceiling, run=str(a.out))
        if a.tokens_per_run:
            runs = len(tasks) * len(profiles) * a.seeds * len(harnesses)
            try:
                estimate = estimate_run_usd(prices, runs, a.tokens_per_run)
                guard.preflight(estimate)
            except (BudgetExceeded, PriceUnknown) as e:
                print(f"not started: {e}", file=sys.stderr)
                return 3
            print(f"estimate: ${estimate:.2f} for {runs} runs; ${ledger.remaining_usd:.2f} left under the cap")
    external = [h for h in harnesses if h in ("claude-code", "codex")]
    if external and not a.subscription:
        print(f"{', '.join(external)}: an external CLI calls its own model, which the budget guard cannot stop. "
              "Pass --subscription to confirm it runs under a subscription with no per-call charge.", file=sys.stderr)
        return 2
    adapters = {}
    clients = []
    for h in harnesses:
        if h == "shell":
            if not a.model:
                print("--model is required for the shell harness", file=sys.stderr)
                return 2
            client = client_for(a.model)
            clients.append(client)
            adapters[h] = ShellHarnessAdapter(client if rehearsal else GuardedClient(client, guard), prices=prices,
                                              long_context_tokens=a.long_context_tokens, docker_image=a.t6_image,
                                              descriptions=_descriptions(a.descriptions))
        elif h == "claude-code":
            adapters[h] = ClaudeCodeAdapter(model=a.cli_model, prices=prices)
        elif h == "codex":
            adapters[h] = CodexAdapter(model=a.cli_model, prices=prices)
        else:
            print(f"unknown harness {h}", file=sys.stderr)
            return 2
    judge = GuardedClient(client_for(a.judge_model), guard) if a.judge_model else None
    manifest = {"prices": {"input_per_mtok": a.price_in, "output_per_mtok": a.price_out},
                "step": "rehearsal" if rehearsal else a.step,
                "subscription_harnesses": external}
    try:
        out = run(RunSpec(tasks=tasks, profiles=profiles, adapters=adapters, seeds=a.seeds, first_seed=a.first_seed,
                          out_dir=Path(a.out),
                          judge=judge, workers=a.workers, record=not a.no_record, manifest=manifest))
    except BudgetExceeded as e:
        print(f"stopped: {e}\nresults so far: {Path(a.out) / 'results.jsonl'}", file=sys.stderr)
        return 3
    print(f"results: {out}")
    _report_provider_cost(clients, Path(a.out))
    if guard:
        s = guard.ledger.state()
        print(f"spent: ${s['spent_usd']:.4f} of ${s['cap_usd']:.2f} ({guard.ledger.path})")
    return 0


def _report_provider_cost(clients: list, out: Path) -> None:
    """The cost the provider reported, beside the ledger's own pricing (the BP-58 smoke price check)."""
    reported = [c for c in clients if getattr(c, "reported_calls", 0)]
    if not reported:
        return
    usd = sum(c.reported_usd for c in reported)
    calls = sum(c.reported_calls for c in reported)
    (out / "provider_cost.json").write_text(json.dumps({"usd": usd, "calls": calls}, indent=2) + "\n")
    print(f"provider-reported cost: ${usd:.4f} over {calls} call(s)")


def cmd_issues(a: argparse.Namespace) -> int:
    report = issues.sweep([Path(p) for p in a.paths])
    out = Path(a.out) if a.out else Path(a.paths[0])
    j, m = issues.write(report, out)
    print(issues.markdown(report, examples=a.examples))
    print(f"written: {j} and {m}")
    return 0


def cmd_replay(a: argparse.Namespace) -> int:
    ws = Path(a.workspace) if a.workspace else None
    try:
        if a.mode == "model":
            report = replay.replay_model(Bundle(a.bundle[0]), ws, Path(a.record) if a.record else None)
        elif a.mode == "tools":
            report = replay.replay_tools(Bundle(a.bundle[0]), ws, a.cerag)
        else:
            bundles = [b for p in a.bundle for b in issues.bundles_in(Path(p))]
            report = replay.replay_retrieval(bundles, a.cerag, json.loads(a.override) if a.override else None,
                                             a.k, ws)
    except RuntimeError as e:
        print(f"replay: {e}", file=sys.stderr)
        return 2
    if a.out:
        Path(a.out).write_text(json.dumps(report, indent=1) + "\n")
    print(json.dumps(report, indent=1))
    if a.mode == "model":
        return 0 if report["status"] == "reproduced" else 1
    if a.mode == "tools":
        return 0 if not report.get("different") else 1
    return 0


def cmd_ledger(a: argparse.Namespace) -> int:
    ledger = Ledger(a.ledger)
    s = ledger.state()
    by_step: Counter = Counter()
    for e in s["entries"]:
        by_step[e.get("step", "")] += e["usd"]
    print(f"ledger     {ledger.path}")
    print(f"cap        ${s['cap_usd']:.2f}")
    print(f"spent      ${s['spent_usd']:.4f} in {len(s['entries'])} call(s)")
    print(f"remaining  ${s['cap_usd'] - s['spent_usd']:.4f}")
    for step, usd in sorted(by_step.items()):
        print(f"  step {step or '(none)':<14} ${usd:.4f}")
    return 0


def cmd_report(a: argparse.Namespace) -> int:
    runs = Path(a.runs)
    rows = list(read_jsonl(runs / "results.jsonl"))
    path = write_report(rows, runs, baseline=a.baseline, title=a.title, production=a.production)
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
            if a.price_in is None or a.price_out is None:
                print("--price-in and --price-out are required: a paid call needs a price before it is sent",
                      file=sys.stderr)
                return 2
            guard = BudgetGuard(Ledger(a.ledger), Prices(a.price_in, a.price_out), step=a.step,
                                step_ceiling_usd=a.step_ceiling, run=str(a.out))
            selectors[h] = toolsel.shell_selector(GuardedClient(client_for(a.model), guard), Path(a.manifest),
                                                  _descriptions(a.descriptions), a.profile)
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


def cmd_support(a: argparse.Namespace) -> int:
    items = support.load_set(a.set)
    client = None
    if a.model:
        if a.price_in is None or a.price_out is None:
            print("--price-in and --price-out are required: a paid call needs a price before it is sent", file=sys.stderr)
            return 2
        guard = BudgetGuard(Ledger(a.ledger), Prices(a.price_in, a.price_out), step=a.step,
                            step_ceiling_usd=a.step_ceiling, run=str(a.out))
        client = GuardedClient(client_for(a.model), guard)
    r = support.evaluate(items, client)
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "support-agreement.json").write_text(json.dumps(r, indent=2, sort_keys=True) + "\n")
    for k in ("baseline", "judge"):
        if k in r:
            x = r[k]
            print(f"{k}: accuracy {x['accuracy']:.1%}, kappa {x['kappa']:.2f} over {x['n']} items "
                  f"({x['unanswered']} unanswered)")
    print(f"labelled by: {', '.join(r['labellers'])}; report: {out / 'support-agreement.json'}")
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
    s.add_argument("--model", help="model for the shell harness: provider/model through OpenRouter, else Anthropic's API")
    s.add_argument("--cli-model", help="model passed to external CLIs; their default when omitted")
    s.add_argument("--judge-model", help="model for the T2 rubric judge")
    s.add_argument("--price-in", type=float, help="USD per million input tokens")
    s.add_argument("--price-out", type=float, help="USD per million output tokens")
    s.add_argument("--seeds", type=int, default=1)
    s.add_argument("--first-seed", type=int, default=0, help="the first seed of this pass; later passes add seeds")
    s.add_argument("--workers", type=int, default=1)
    s.add_argument("--classes", help="comma-separated task classes to run")
    s.add_argument("--limit", type=int)
    s.add_argument("--long-context-tokens", type=int, default=120_000)
    s.add_argument("--t6-image", help="container image for T6 commands in the shell harness")
    s.add_argument("--descriptions", help="JSON of tool name to description: B1 description variants (shell harness)")
    s.add_argument("--out", required=True)
    s.add_argument("--ledger", help="spend ledger (default $CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.add_argument("--step", default="main", help="budget step this run belongs to: smoke, main or confirmation")
    s.add_argument("--step-ceiling", type=float, help="most this step may spend in total, in USD")
    s.add_argument("--tokens-per-run", type=float,
                   help="measured tokens per task run (from the rehearsal); refuses to start if the estimate does "
                        "not fit")
    s.add_argument("--subscription", action="store_true",
                   help="external CLIs run under a subscription with no per-call charge")
    s.add_argument("--no-record", action="store_true", help="do not write run bundles")
    s.set_defaults(fn=cmd_run)

    s = sub.add_parser("issues", help="find and rank issues in run bundles (BP-57)")
    s.add_argument("paths", nargs="+", help="run directories or bundles")
    s.add_argument("--out", help="where issues.json and issues.md go (default: the first path)")
    s.add_argument("--examples", type=int, default=3)
    s.set_defaults(fn=cmd_issues)

    s = sub.add_parser("replay", help="replay a recorded run at no cost (BP-57)")
    s.add_argument("bundle", nargs="+", help="a run bundle (retrieval mode also takes run directories)")
    s.add_argument("--mode", choices=["tools", "model", "retrieval"], default="model")
    s.add_argument("--workspace", help="the repository at the task's base commit, when the recorded one is gone")
    s.add_argument("--cerag", help="the cerag binary to replay against (default $CERAG_BIN or PATH)")
    s.add_argument("--override", help="retrieval mode: JSON of tool arguments to override, e.g. {\"mode\": \"ranked\"}")
    s.add_argument("-k", type=int, default=10, help="retrieval mode: results per query that count")
    s.add_argument("--record", help="model mode: write the replayed run to this bundle directory")
    s.add_argument("--out", help="write the report to this file")
    s.set_defaults(fn=cmd_replay)

    s = sub.add_parser("ledger", help="show the spend ledger and what is left under the cap")
    s.add_argument("--ledger", help="ledger file (default $CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.set_defaults(fn=cmd_ledger)

    s = sub.add_parser("report", help="write report.md and cost_quality.svg for a run directory")
    s.add_argument("--runs", required=True)
    s.add_argument("--production", default=None, help="profile in production, marked on the frontier (NFR-091)")
    s.add_argument("--baseline", default="B0")
    s.add_argument("--title", default="Evaluation report")
    s.set_defaults(fn=cmd_report)

    s = sub.add_parser("toolsel", help="tool-selection accuracy for CERAG's core tools (TOOL-002)")
    s.add_argument("--set", default="eval/sets/tool-selection.jsonl")
    s.add_argument("--harnesses", default="shell")
    s.add_argument("--model", help="model for the shell harness: provider/model through OpenRouter, else Anthropic's API")
    s.add_argument("--cli-model", help="model passed to external CLIs; their default when omitted")
    s.add_argument("--repo", help="repository the external CLIs reach CERAG over (indexed first)")
    s.add_argument("--price-in", type=float, help="USD per million input tokens (shell harness)")
    s.add_argument("--price-out", type=float, help="USD per million output tokens (shell harness)")
    s.add_argument("--ledger", help="spend ledger (default $CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.add_argument("--step", default="main", help="budget step: smoke, main or confirmation")
    s.add_argument("--step-ceiling", type=float, help="most this step may spend in total, in USD")
    s.add_argument("--manifest", default="docs/tools/manifest.json", help="pinned tool definitions (shell harness)")
    s.add_argument("--descriptions", help="JSON of tool name to description: a variant to evaluate (shell harness)")
    s.add_argument("--profile", default="core", choices=["core", "full"],
                   help="tool profile offered; items for tools outside it are skipped (the M1 gate uses core)")
    s.add_argument("--seeds", type=int, default=1)
    s.add_argument("--workers", type=int, default=4)
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_toolsel)

    s = sub.add_parser("support", help="agreement of the citation support judge with labelled claims (CTX-064)")
    s.add_argument("--set", default="eval/sets/support-calibration.jsonl")
    s.add_argument("--model", help="judge model (provider/model through OpenRouter, else Anthropic); without it, the lexical baseline only")
    s.add_argument("--price-in", type=float, help="USD per million input tokens")
    s.add_argument("--price-out", type=float, help="USD per million output tokens")
    s.add_argument("--ledger", help="spend ledger (default $CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.add_argument("--step", default="main", help="budget step: smoke, main or confirmation")
    s.add_argument("--step-ceiling", type=float, help="most this step may spend in total, in USD")
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_support)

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

    s = sub.add_parser("layers", help="BP-31: layer decisions (RET-040), bake-off report and frontier")
    s.add_argument("--ablation", required=True, help="directory of `cerag eval ablate` rows")
    s.add_argument("--bakeoff", required=True, help="directory of `cerag eval bakeoff` results")
    s.add_argument("--out", required=True, help="where to write the records (docs/eval/bp31)")
    s.add_argument("--spend", help="the gateway's spend ledger, recorded once into the development ledger")
    s.add_argument("--ledger", help="development ledger (default CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.add_argument("--tolerance", type=float, default=0.02)
    s.add_argument("--min-queries", type=int, default=20)
    s.add_argument("--cost-budget", type=float, default=0.001, help="USD per query")
    s.add_argument("--waive-latency", metavar="REASON",
                   help="waive the latency rule, with who decided it, when and why (recorded in each decision)")
    s.set_defaults(fn=cmd_layers)

    s = sub.add_parser("derived", help="BP-53: generated-knowledge layer decisions (RET-040, ING-093, ING-094)")
    s.add_argument("--ablation", required=True, help="directory of `cerag eval ablate` rows (B2, B2D, B2S, B2DS)")
    s.add_argument("--out", required=True, help="where to write the records (docs/eval/bp53)")
    s.add_argument("--generation", help="the report of `cerag derived generate --report`")
    s.add_argument("--spend", help="the gateway's spend ledger, recorded once into the development ledger")
    s.add_argument("--ledger", help="development ledger (default CERAG_LEDGER or ~/.cerag/ledger.json)")
    s.add_argument("--normalise", action="store_true", help="rewrite --spend one record per line first")
    s.add_argument("--tolerance", type=float, default=0.02)
    s.add_argument("--min-queries", type=int, default=20)
    s.add_argument("--cost-budget", type=float, default=0.001, help="USD per query")
    s.set_defaults(fn=cmd_derived)

    s = sub.add_parser("utilisation", help="BP-34: explored versus used (CTX-052) and read-path outcomes (REL-043)")
    s.add_argument("--runs", required=True, help="a directory of run bundles")
    s.add_argument("--out", help="where to write the report (markdown)")
    s.set_defaults(fn=cmd_utilisation)

    s = sub.add_parser("outcomes", help="BP-51: write-pilot outcomes and the stage 4 to 5 gate (REL-040 to REL-065)")
    s.add_argument("--pulls", required=True, help="pull-request records, JSONL")
    s.add_argument("--repo", action="append", default=[], metavar="NAME=PATH",
                   help="a local clone with refs/notes/cerag-authorship fetched; repeat per repository")
    s.add_argument("--ref", default="HEAD", help="the base branch in each clone")
    s.add_argument("--as-of", required=True, help="the measurement date, ISO 8601")
    s.add_argument("--plan", help="the pre-registered plan (JSON); evaluates the gate when given")
    s.add_argument("--policy", help="policy/write-pilot.json, for the opt-in check")
    s.add_argument("--out", required=True, help="a directory for outcomes.json and outcomes.md")
    s.set_defaults(fn=cmd_outcomes)

    s = sub.add_parser("shadow-gate", help="BP-33: the shadow gate record (release stage 1 to 2)")
    s.add_argument("dirs", nargs="+", help="`cerag shadow history` output directories, one per repository")
    s.add_argument("--ship", default="B4", help="the profile that ships")
    s.add_argument("--parity", choices=["passed", "failed"], help="the permission parity suite's result in the same make check")
    s.add_argument("--waive-latency", metavar="REASON")
    s.add_argument("--out", required=True)
    s.set_defaults(fn=cmd_shadow_gate)

    a = p.parse_args(argv)
    return a.fn(a)


def cmd_utilisation(a: argparse.Namespace) -> int:
    from . import utilisation
    from .recorder import Bundle
    runs = Path(a.runs)
    bundles = [Bundle(p.parent) for p in sorted(runs.rglob("manifest.json"))]
    md = utilisation.markdown(utilisation.analyse(bundles))
    if a.out:
        Path(a.out).write_text(md)
    print(md)
    return 0


def cmd_outcomes(a: argparse.Namespace) -> int:
    from . import outcomes
    repos = {}
    for item in a.repo:
        name, sep, path = item.partition("=")
        if not sep:
            raise SystemExit(f"--repo expects NAME=PATH, got {item!r}")
        repos[name] = Path(path)
    plan = json.loads(Path(a.plan).read_text()) if a.plan else None
    report = outcomes.analyse(outcomes.load(Path(a.pulls)), repos, a.ref, outcomes.when(a.as_of), plan)
    decision = None
    if plan:
        policy = json.loads(Path(a.policy).read_text()) if a.policy else {}
        decision = outcomes.gate(report, plan, policy)
    out = Path(a.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "outcomes.json").write_text(json.dumps({"report": report, "gate": decision}, indent=2) + "\n")
    md = outcomes.markdown(report, decision)
    (out / "outcomes.md").write_text(md)
    print(md)
    return 0 if decision is None or decision["pass"] else 1


def cmd_shadow_gate(a: argparse.Namespace) -> int:
    from . import shadow
    parity = None if a.parity is None else a.parity == "passed"
    md, verdict = shadow.report([Path(d) for d in a.dirs], ship=a.ship, parity_passed=parity, latency_waiver=a.waive_latency)
    out = Path(a.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text(md)
    print(f"{verdict}: {out}")
    return 0


def cmd_derived(a: argparse.Namespace) -> int:
    from . import derived
    if a.normalise and a.spend:
        print(f"ledger: {derived.normalise_ledger(Path(a.spend))} records")
    v = derived.run(Path(a.ablation), Path(a.out), Path(a.generation) if a.generation else None,
                    Path(a.spend) if a.spend else None, Path(a.ledger) if a.ledger else None,
                    a.tolerance, a.min_queries, a.cost_budget)
    for k, x in v.items():
        print(f"{k}: {x}")
    return 0


def cmd_layers(a: argparse.Namespace) -> int:
    from . import layers
    v = layers.run(Path(a.ablation), Path(a.bakeoff), Path(a.out), Path(a.spend) if a.spend else None,
                   Path(a.ledger) if a.ledger else None, a.tolerance, a.min_queries, a.cost_budget,
                   a.waive_latency)
    for k, x in v.items():
        print(f"{k}: {x}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
