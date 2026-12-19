"""The issue finder (BP-57): reads run bundles and says what went wrong, where, and how to reproduce it.

It works from what the flight recorder wrote: tool events, decision records, the tool cassette, the
harness's tool calls and the graded result. Each issue has a class, the runs it affects, the trace IDs,
the evidence, and the replay command that reproduces it.

| Class | Detected by |
|---|---|
| answer cut off | a failed run whose last model turn stopped at its output cap with no answer (hidden reasoning can use the whole turn) |
| format miss | a failed run that answered without the final JSON object its task class asks for, so nothing could be graded |
| retrieval miss | a failed run in which no gold file was among any candidates, results or opened files |
| ranking miss | a gold file was among the candidates and ranked below everything returned |
| cut by cap | a gold file was ranked inside the requested page and left out by the token cap |
| wrong route | a search found nothing on its route while another route found a gold file; or the route differs from a labelled one |
| wrong tool | the first tool differs from the labelled tool, or a shell tool was used where CERAG's tools were offered |
| unused evidence | a gold file was returned or opened, and never cited |
| wrong answer with evidence | a gold file was cited and the answer was still graded wrong |
| stale index | a call was answered by an index behind the working tree |
| tool error | a tool returned an error, grouped by tool and error class |
| loop | the same call was made three times or more, or results were repeatedly omitted and never paged |
| budget exhausted | the run ended on its tool-call, time or cost budget; with no answer, it is the failed run's cause |
| slow stage | a call was slower than its latency objective, with the stage that took longest |
| harness fault | the harness, the container or the grader failed; such runs are not quality results |

The four retrieval classes and the two evidence classes are exclusive: a failed run gets the first one
that applies, because it names the earliest layer that lost the gold file. The other classes are
reported for any run, failed or not.
"""

from __future__ import annotations

import json
import math
from collections import Counter, defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

from .attribution import FAIL_BELOW
from .cerag_tools import operation, target_path
from .grading import citations_in, final_json, normalise_path
from .recorder import Bundle

CLASSES = ("harness fault", "answer cut off", "format miss", "retrieval miss", "ranking miss", "cut by cap", "wrong route", "wrong tool",
           "unused evidence", "wrong answer with evidence", "stale index", "tool error", "loop",
           "budget exhausted", "slow stage")

# Latency objectives per tool call in milliseconds (requirement.md NFR-001, p95 for class M).
OBJECTIVE_MS = {"search": 300, "symbol": 100, "outline": 100, "open": 100, "tree": 100, "repo_map": 500,
                "history": 500, "index_status": 100}
CERAG_OPS = set(OBJECTIVE_MS)
# The key of the final JSON object each graded class asks for (profiles.ANSWER_FORMAT).
ANSWER_KEYS = {"T1": "locations", "T3": "affected", "T4": "findings"}
LOOP_REPEATS = 3


@dataclass
class Issue:
    cls: str
    bundle: str
    task: str
    detail: str
    failed_run: bool
    trace_ids: list[str] = field(default_factory=list)
    evidence: dict[str, Any] = field(default_factory=dict)
    replay: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {"class": self.cls, "bundle": self.bundle, "task": self.task, "detail": self.detail,
                "failed_run": self.failed_run, "trace_ids": self.trace_ids, "evidence": self.evidence,
                "replay": self.replay}


def _path(citation: str) -> str:
    return normalise_path(target_path(citation or ""))


def _item_paths(items: Any) -> list[str]:
    out = []
    for it in items or []:
        if isinstance(it, dict):
            p = it.get("path") or _path(it.get("citation", ""))
            if p:
                out.append(normalise_path(p))
    return out


def _failed(result: dict[str, Any]) -> bool:
    s = result.get("score")
    return isinstance(s, (int, float)) and not math.isnan(s) and s < FAIL_BELOW


def find(bundle: Bundle) -> list[Issue]:
    """Issues in one run bundle."""
    manifest, result = bundle.manifest(), bundle.result()
    events, decisions = bundle.events(), bundle.decisions()
    name = bundle.dir.name
    task = (manifest.get("task") or {}).get("id") or result.get("task_id") or name
    gold = {normalise_path(g) for g in manifest.get("gold_files") or []}
    failed = _failed(result)
    error = result.get("error") or ""
    issues: list[Issue] = []

    def add(cls: str, detail: str, replay: str = "model", trace_ids: list[str] | None = None, **evidence: Any):
        cmd = (f"cerag replay {bundle.dir}" if replay == "tools"
               else f"python3 -m cerag_eval replay {bundle.dir} --mode {replay}")
        issues.append(Issue(cls, name, task, detail, failed, sorted(set(trace_ids or [])), evidence, cmd))

    tool_events = [e for e in events if e.get("event") == "tool_called"]
    harness_calls = [e for e in events if e.get("event") == "harness_tool_called"]
    run_trace = [manifest["trace_id"]] if manifest.get("trace_id") else []

    # ---------------------------------------------------------------- harness fault and budget
    grade = result.get("grade") or {}
    if "exception" in grade or (error and "budget" not in error):
        add("harness fault", (error or "the grader raised")[:300], trace_ids=run_trace,
            exception=str(grade.get("exception", ""))[-600:])
    if "budget" in error or any(e.get("event") == "run_aborted" for e in events):
        add("budget exhausted", error or "the run was stopped by the spend cap", trace_ids=run_trace,
            tool_calls=result.get("tool_calls"), wall_s=result.get("wall_s"))

    # ---------------------------------------------------------------- tool errors, staleness, slowness
    errors: dict[tuple[str, str], list[dict[str, Any]]] = defaultdict(list)
    for e in tool_events:
        if e.get("status") == "error":
            errors[(e.get("tool", "?"), e.get("error_class") or "unknown")].append(e)
    for (tool, cls), es in sorted(errors.items()):
        add("tool error", f"`{tool}` failed with `{cls}` {len(es)} time(s)", "tools",
            [e["trace_id"] for e in es if e.get("trace_id")], tool=tool, error_class=cls,
            parameters=sorted({str(e.get("parameter")) for e in es if e.get("parameter")}),
            request_hashes=[e.get("request_hash") for e in es][:5])
    # The harness's own refusals once a budget is spent are not tool errors: they are reported as
    # "budget exhausted" (BP-58: they were most of the live run's "tool errors").
    refused = {e.get("result_blob") for e in harness_calls if e.get("status") == "error"
               and "budget exhausted" in (bundle.blob_text(e.get("result_blob")) or "")}
    harness_errors = Counter(operation(e.get("tool", "?")) for e in harness_calls
                             if e.get("status") == "error" and e.get("result_blob") not in refused)
    for tool, n in sorted(harness_errors.items()):
        if not any(t == tool for t, _ in errors):
            add("tool error", f"`{tool}` returned an error to the model {n} time(s)", trace_ids=run_trace, tool=tool)

    stale = [e for e in tool_events if e.get("freshness") not in (None, "fresh")]
    if stale:
        worst = max(stale, key=lambda e: e.get("lag_commits") or 0)
        add("stale index", f"{len(stale)} call(s) were answered by an index behind HEAD "
            f"(up to {worst.get('lag_commits')} commits)", "tools", [e["trace_id"] for e in stale if e.get("trace_id")],
            freshness=worst.get("freshness"), lag_commits=worst.get("lag_commits"),
            lag_seconds=worst.get("lag_seconds"), generation=worst.get("generation"))

    slow: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for e in tool_events:
        limit = OBJECTIVE_MS.get(e.get("tool", ""))
        if limit and (e.get("duration_ms") or 0) > limit:
            slow[e["tool"]].append(e)
    for tool, es in sorted(slow.items()):
        worst = max(es, key=lambda e: e["duration_ms"])
        stages = worst.get("stages") or {}
        stage = max(stages, key=stages.get) if stages else None
        add("slow stage", f"`{tool}` took {worst['duration_ms']:.0f} ms against {OBJECTIVE_MS[tool]} ms "
            f"({len(es)} call(s) over); the longest stage was `{stage}`", "tools",
            [e["trace_id"] for e in es if e.get("trace_id")], tool=tool, stage=stage, stages=stages,
            duration_ms=worst["duration_ms"], objective_ms=OBJECTIVE_MS[tool])

    # ---------------------------------------------------------------- loops
    repeats = Counter(e.get("request_hash") for e in tool_events if e.get("request_hash"))
    if not tool_events:
        repeats = Counter(json.dumps([e.get("tool"), e.get("args")], sort_keys=True) for e in harness_calls)
    looped = {k: n for k, n in repeats.items() if n >= LOOP_REPEATS}
    if looped:
        sample = bundle.tool_exchange(next(iter(looped))) or {}
        add("loop", f"{len(looped)} call(s) were repeated {LOOP_REPEATS} times or more "
            f"(the most repeated: {max(looped.values())} times)", trace_ids=run_trace,
            tool=sample.get("tool"), args=sample.get("args"), repeats=max(looped.values()))
    with_omitted = [e for e in tool_events if (e.get("omitted") or 0) > 0 and e.get("status") == "ok"]
    if len(with_omitted) >= LOOP_REPEATS and not any(e.get("cursor") for e in tool_events):
        add("loop", f"{len(with_omitted)} calls left results out and no cursor was ever followed",
            trace_ids=run_trace, calls=len(with_omitted))

    # ---------------------------------------------------------------- wrong tool
    cerag_profile = bool(manifest.get("cerag")) or any(operation(e.get("tool", "")) in CERAG_OPS and
                                                       e.get("tool", "").startswith(("cerag_", "mcp__"))
                                                       for e in harness_calls)
    expected_tool = (manifest.get("expected") or {}).get("tool")
    if harness_calls and expected_tool and operation(harness_calls[0].get("tool", "")) != expected_tool:
        add("wrong tool", f"the first tool was `{operation(harness_calls[0]['tool'])}`; the labelled tool is "
            f"`{expected_tool}`", trace_ids=run_trace, first_tool=harness_calls[0].get("tool"), expected=expected_tool)
    if cerag_profile:
        shell = [e for e in harness_calls if not e.get("tool", "").startswith(("cerag_", "mcp__cerag__"))]
        if shell:
            add("wrong tool", f"{len(shell)} call(s) used a shell tool although CERAG's tools were offered",
                trace_ids=run_trace, tools=sorted({e.get("tool", "?") for e in shell}))

    # ---------------------------------------------------------------- wrong route
    expected_route = (manifest.get("expected") or {}).get("route")
    for d in decisions:
        if d.get("kind") == "route" and expected_route and d["data"].get("class") != expected_route \
                and not d["data"].get("overridden"):
            add("wrong route", f"the router chose `{d['data'].get('class')}`; the labelled class is "
                f"`{expected_route}`", "tools", [d["trace_id"]] if d.get("trace_id") else [],
                query=d["data"].get("query"), chosen=d["data"].get("class"), expected=expected_route)
    responses: dict[str, dict[str, Any]] = {}
    for e in tool_events:
        h = e.get("request_hash")
        if h and h not in responses:
            x = bundle.tool_exchange(h)
            if x:
                responses[h] = x
    for h, x in responses.items():
        r = x.get("response") or {}
        if x.get("tool") == "search" and not x.get("is_error") and not r.get("results") and r.get("near"):
            near = set(_item_paths(r["near"]))
            if near & gold:
                add("wrong route", "a search found nothing on its route while another route found a gold file",
                    "tools", [r["trace_id"]] if r.get("trace_id") else [], query=(x.get("args") or {}).get("query"),
                    route=r.get("route"), gold_in_near=sorted(near & gold), request_hash=h)

    # ---------------------------------------------------------------- answer cut off (failed runs)
    # The model's last turn ran into its output cap and left no answer: the output cap, not retrieval, lost
    # the run, so the retrieval chain below is not consulted (BP-58: the first live failure was this).
    model_turns = [e for e in events if e.get("event") == "model_called"]
    if failed and model_turns and model_turns[-1].get("stop_reason") == "max_tokens" \
            and not (result.get("answer") or "").strip():
        add("answer cut off", f"the last model turn stopped at its output cap of {model_turns[-1].get('output_tokens')} "
            "tokens with no answer", trace_ids=run_trace, turns=len(model_turns),
            cut_turns=sum(1 for e in model_turns if e.get("stop_reason") == "max_tokens"))

    # ---------------------------------------------------------------- format miss (failed runs)
    answer = (result.get("answer") or "").strip()
    key = ANSWER_KEYS.get(str((manifest.get("task") or {}).get("class")))
    if failed and answer and key:
        obj = final_json(answer)
        if not isinstance(obj, dict) or not isinstance(obj.get(key), list):
            add("format miss", f"the answer has no final JSON object with `{key}`, so it could not be graded",
                trace_ids=run_trace, expected_key=key, answer_chars=len(answer))

    # ---------------------------------------------------------------- the retrieval chain (failed runs)
    # A failed run gets the first cause that applies. A run that ended with no answer (its budget spent, or
    # its last turn cut off) or with an answer the grader could not read lost nothing to retrieval or to
    # unused evidence (BP-58: 14 runs were blamed on unused evidence that had never answered).
    ended_unanswered = not answer and any(i.cls == "budget exhausted" for i in issues)
    if failed and gold and not ended_unanswered and \
            not any(i.cls in ("harness fault", "answer cut off", "format miss") for i in issues):
        returned: set[str] = set()
        for x in responses.values():
            if not x.get("is_error"):
                returned |= set(_item_paths((x.get("response") or {}).get("results")))
        opened: set[str] = set()
        for e in harness_calls:
            args = e.get("args") or {}
            op = operation(e.get("tool", ""))
            if e.get("status") != "ok":
                continue
            if op == "open" and isinstance(args.get("target"), str):
                opened.add(_path(args["target"]))
            for key in ("path", "file_path", "file"):
                if isinstance(args.get(key), str) and op in ("read", "read_file", "view", "outline"):
                    opened.add(normalise_path(args[key]))
        cited = {c.path for c in citations_in(result.get("answer") or "")}
        cut: set[str] = set()
        ranked_below: set[str] = set()
        candidates: set[str] = set()
        evidence_trace: list[str] = []
        for d in decisions:
            data, kind = d.get("data") or {}, d.get("kind")
            if kind == "candidates":
                for lst in data.get("lists") or []:
                    candidates |= set(_item_paths(lst.get("top")))
            elif kind == "fused":
                candidates |= set(_item_paths(data.get("top")))
            elif kind == "page":
                omitted = _item_paths(data.get("omitted"))
                room = max(0, (data.get("limit") or 0) - len(data.get("returned") or []))
                inside = omitted[:room] if data.get("stopped_by") == "tokens" else []
                cut |= set(inside)
                ranked_below |= set(omitted[len(inside):])
                if (set(omitted) & gold) and d.get("trace_id"):
                    evidence_trace.append(d["trace_id"])
        seen = returned | opened
        if not tool_events and (result.get("context") or {}).get("explored_recall"):
            # A shell-tool run records no candidates: the graded context says whether a gold file was opened.
            seen |= gold
        if not seen & gold:
            if cut & gold:
                add("cut by cap", "a gold file was ranked inside the requested page and the token cap left it out",
                    "retrieval", evidence_trace or run_trace, gold=sorted(cut & gold))
            elif (ranked_below | candidates) & gold:
                add("ranking miss", "a gold file was among the candidates and ranked below everything returned",
                    "retrieval", evidence_trace or run_trace, gold=sorted((ranked_below | candidates) & gold))
            else:
                add("retrieval miss", "no gold file was among the candidates, the results or the opened files",
                    "retrieval", run_trace, gold=sorted(gold), searches=len(
                        [x for x in responses.values() if x.get("tool") in ("search", "symbol")]))
        elif not cited & gold:
            add("unused evidence", "a gold file was returned or opened and never cited in the answer",
                trace_ids=run_trace, gold_seen=sorted(seen & gold), opened=sorted(opened & gold))
        else:
            add("wrong answer with evidence", "a gold file was cited and the answer was still graded wrong",
                trace_ids=run_trace, gold_cited=sorted(cited & gold))
    return issues


def bundles_in(path: Path) -> list[Bundle]:
    """The bundles under a path: the path itself, its `bundles/` directory, or its sub-directories."""
    path = Path(path)
    if (path / "events.jsonl").exists() or (path / "manifest.json").exists():
        return [Bundle(path)]
    root = path / "bundles" if (path / "bundles").is_dir() else path
    return [Bundle(p) for p in sorted(root.iterdir())
            if p.is_dir() and ((p / "events.jsonl").exists() or (p / "manifest.json").exists())]


def sweep(paths: list[Path]) -> dict[str, Any]:
    """Runs the issue finder over bundles and ranks the classes: most failed runs first, then most runs."""
    bundles = [b for p in paths for b in bundles_in(Path(p))]
    by_class: dict[str, list[Issue]] = defaultdict(list)
    failed_runs = 0
    unexplained = []
    for b in bundles:
        found = find(b)
        (b.dir / "issues.json").write_text(json.dumps([i.to_dict() for i in found], indent=1) + "\n")
        if _failed(b.result()):
            failed_runs += 1
            if not found:
                unexplained.append(b.dir.name)
        for i in found:
            by_class[i.cls].append(i)
    ranked = sorted(by_class.items(), key=lambda kv: (-len({i.bundle for i in kv[1] if i.failed_run}),
                                                      -len({i.bundle for i in kv[1]}), CLASSES.index(kv[0])))
    return {"bundles": len(bundles), "failed_runs": failed_runs, "failed_runs_without_an_issue": unexplained,
            "classes": [{"class": cls, "runs": len({i.bundle for i in items}),
                         "failed_runs": len({i.bundle for i in items if i.failed_run}),
                         "issues": [i.to_dict() for i in items]} for cls, items in ranked]}


def markdown(report: dict[str, Any], examples: int = 3) -> str:
    md = ["# Issues", "",
          f"{report['bundles']} run bundle(s), {report['failed_runs']} failed run(s). "
          f"{len(report['failed_runs_without_an_issue'])} failed run(s) have no attributed issue.", "",
          "| Rank | Class | Failed runs | Runs |", "|---|---|---|---|"]
    for n, c in enumerate(report["classes"], start=1):
        md.append(f"| {n} | {c['class']} | {c['failed_runs']} | {c['runs']} |")
    for c in report["classes"]:
        md += ["", f"## {c['class'].capitalize()}", ""]
        for i in c["issues"][:examples]:
            md.append(f"- **{i['task']}** (`{i['bundle']}`): {i['detail']}")
            if i["trace_ids"]:
                md.append(f"  - Trace: `{i['trace_ids'][0]}`")
            md.append(f"  - Reproduce: `{i['replay']}`")
        if len(c["issues"]) > examples:
            md.append(f"- and {len(c['issues']) - examples} more in `issues.json`")
    if report["failed_runs_without_an_issue"]:
        md += ["", "## Failed runs with no attributed issue", ""]
        md += [f"- `{b}`" for b in report["failed_runs_without_an_issue"]]
    return "\n".join(md) + "\n"


def write(report: dict[str, Any], out: Path) -> tuple[Path, Path]:
    out.mkdir(parents=True, exist_ok=True)
    j, m = out / "issues.json", out / "issues.md"
    j.write_text(json.dumps(report, indent=1) + "\n")
    m.write_text(markdown(report))
    return j, m
