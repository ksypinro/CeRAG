"""The M1 go-or-stop gate (BP-13; implementation plan, Stage M1).

> If B1 does not beat B0 on context precision and tokens per task at equal task success, stop before
> M2. Tool selection at least 0.90 across three harnesses.

For each harness with both profiles, on task classes T1 to T3, paired by task (seeds averaged first):

| Criterion | Passes | Fails |
|---|---|---|
| Context precision (explored files) | B1 − B0 interval entirely above 0 | interval entirely at or below 0 |
| Tokens per task | B1 − B0 interval entirely below 0 | interval entirely at or above 0 |
| Task success no worse | not significantly worse (upper bound at least 0) and the point estimate within the margin (5 points) | significantly worse, or the point estimate more than the margin below |
| Tool selection | accuracy at least 0.90 | accuracy below 0.90 |

"No worse" is read as "not significantly worse, and not worse by more than the margin". A formal
non-inferiority test (lower bound above −margin) needs far more tasks than the private set has: with about
100 binary tasks the interval is about ±12 points even when the profiles are equal. The record shows the
lower bound, so a reviewer can see how close the formal test came.

Anything else is undecided. A harness with fewer than `min_tasks` shared tasks is undecided on every
paired criterion: the gate is never passed on a small sample. The verdict is **GO** when every criterion
passes on at least three harnesses, **STOP** when any criterion fails, **NOT RUN** without B0 and B1
runs, and **INCONCLUSIVE** otherwise (the record shows the minimum detectable effects, to size the next
run).
"""

from __future__ import annotations

import json
import math
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any

from .stats import Comparison, paired, per_task

CLASSES = ("T1", "T2", "T3")
PASS, FAIL, UNDECIDED, NOT_RUN = "pass", "fail", "undecided", "not run"


@dataclass
class Criterion:
    name: str
    status: str
    value: str
    detail: str = ""


@dataclass
class HarnessResult:
    harness: str
    shared_tasks: int
    criteria: list[Criterion] = field(default_factory=list)

    @property
    def passes(self) -> bool:
        return all(c.status == PASS for c in self.criteria)


@dataclass
class GateResult:
    verdict: str
    harnesses: list[HarnessResult]
    reasons: list[str]
    baseline: str
    candidate: str
    margin: float
    min_tasks: int
    required_harnesses: int


def _per_task(rows: list[dict[str, Any]], value) -> dict[str, float]:
    vals = []
    for r in rows:
        v = value(r)
        if isinstance(v, (int, float)) and not math.isnan(v):
            vals.append((r["task_id"], float(v)))
    return per_task(vals)


def _fmt(c: Comparison, pct: bool) -> str:
    if c.shared_tasks == 0:
        return "n/a"
    d = c.diff
    if pct:
        return f"{d.mean:+.1%} [{d.low:+.1%}, {d.high:+.1%}] (MDE {c.mde:.1%})" if not math.isnan(c.mde) \
            else f"{d.mean:+.1%}"
    return f"{d.mean:+,.0f} [{d.low:+,.0f}, {d.high:+,.0f}]"


def evaluate(rows: list[dict[str, Any]], toolsel: dict[str, Any] | None, baseline: str = "B0", candidate: str = "B1",
             margin: float = 0.05, min_tasks: int = 100, required_harnesses: int = 3,
             threshold: float = 0.90) -> GateResult:
    rows = [r for r in rows if r.get("class") in CLASSES]
    harnesses = sorted({r["harness"] for r in rows if r["profile"] == candidate} &
                       {r["harness"] for r in rows if r["profile"] == baseline})
    results: list[HarnessResult] = []
    for h in harnesses:
        a = [r for r in rows if r["harness"] == h and r["profile"] == baseline]
        b = [r for r in rows if r["harness"] == h and r["profile"] == candidate]
        prec = paired(_per_task(a, lambda r: (r.get("context") or {}).get("explored_precision")),
                      _per_task(b, lambda r: (r.get("context") or {}).get("explored_precision")))
        toks = paired(_per_task(a, lambda r: r.get("input_tokens", 0) + r.get("output_tokens", 0)),
                      _per_task(b, lambda r: r.get("input_tokens", 0) + r.get("output_tokens", 0)))
        succ = paired(_per_task(a, lambda r: r.get("score")), _per_task(b, lambda r: r.get("score")))
        n = succ.shared_tasks
        small = n < min_tasks
        note = f"{n} shared tasks, fewer than {min_tasks}" if small else ""

        def status(ok: bool, bad: bool) -> str:
            return UNDECIDED if small else PASS if ok else FAIL if bad else UNDECIDED

        hr = HarnessResult(h, n)
        hr.criteria.append(Criterion("context precision", status(prec.diff.low > 0, prec.diff.high <= 0),
                                     _fmt(prec, True), note))
        hr.criteria.append(Criterion("tokens per task", status(toks.diff.high < 0, toks.diff.low >= 0),
                                     _fmt(toks, False), note))
        worse = succ.diff.high < 0 or succ.diff.mean < -margin
        hr.criteria.append(Criterion("task success no worse", status(not worse, worse), _fmt(succ, True),
                                     note or ("formal non-inferiority holds" if succ.diff.low >= -margin
                                              else f"formal non-inferiority at -{margin:.0%} not shown")))
        ts = (toolsel or {}).get(h)
        if ts is None:
            hr.criteria.append(Criterion("tool selection", NOT_RUN, "n/a", "no tool-selection run for this harness"))
        else:
            hr.criteria.append(Criterion("tool selection", PASS if ts["accuracy"] >= threshold else FAIL,
                                         f"{ts['accuracy']:.1%} [{ts['low']:.1%}, {ts['high']:.1%}] of {ts['n']}"))
        results.append(hr)

    reasons: list[str] = []
    if not results:
        return GateResult(NOT_RUN, [], [f"no runs with both {baseline} and {candidate} on {', '.join(CLASSES)}"],
                          baseline, candidate, margin, min_tasks, required_harnesses)
    failing = [(h.harness, c.name) for h in results for c in h.criteria if c.status == FAIL]
    if failing:
        reasons += [f"{name} fails on {h}" for h, name in failing]
        verdict = "STOP"
    elif sum(h.passes for h in results) >= required_harnesses:
        verdict = "GO"
    else:
        verdict = "INCONCLUSIVE"
        if len(results) < required_harnesses:
            reasons.append(f"{len(results)} harnesses measured, {required_harnesses} required")
        reasons += [f"{c.name} is {c.status} on {h.harness}{f' ({c.detail})' if c.detail else ''}"
                    for h in results for c in h.criteria if c.status != PASS]
    return GateResult(verdict, results, reasons, baseline, candidate, margin, min_tasks, required_harnesses)


def record(g: GateResult, title: str = "M1 gate: go-or-stop record") -> str:
    md = [f"# {title}", "", f"**Verdict: {g.verdict}**", ""]
    md += [f"{g.candidate} against {g.baseline} on {', '.join(CLASSES)}; success margin {g.margin:.0%}; at least "
           f"{g.min_tasks} shared tasks per harness; {g.required_harnesses} harnesses required.", ""]
    if g.reasons:
        md += ["Why:", "", *(f"- {r}" for r in g.reasons), ""]
    for h in g.harnesses:
        md += [f"## {h.harness} ({h.shared_tasks} shared tasks)", "", "| Criterion | Status | B1 − B0 or value | Note |",
               "|---|---|---|---|"]
        md += [f"| {c.name} | {c.status} | {c.value} | {c.detail} |" for c in h.criteria]
        md.append("")
    md += ["## Decision", "", "| Field | Value |", "|---|---|", "| Date | |", "| Reviewers | |",
           "| Decision (go, stop, rerun) | |", "| Rationale | |", "| Follow-ups | |", ""]
    return "\n".join(md)


def write(g: GateResult, out: Path) -> Path:
    out.mkdir(parents=True, exist_ok=True)
    (out / "gate.json").write_text(json.dumps(asdict(g), indent=1, default=str))
    path = out / "gate.md"
    path.write_text(record(g))
    return path
