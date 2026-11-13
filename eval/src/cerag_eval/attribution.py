"""Failure attribution (EVAL-005, BP-13).

Every failed run gets one primary cause from the fixed list below. Attribution is automatic where the
trace and grade decide it; a stratified sample is then reviewed by hand (`review_sample`), and reviewed
causes override automatic ones, with the agreement rate reported.

Rules, in order, for a run that scored below `FAIL_BELOW`:

| Cause | Rule |
|---|---|
| environment failure | the harness or grader raised, or the run ended in a harness error other than an exhausted budget |
| edit failure | code change (T6) whose tests did not pass |
| retrieval miss | no gold file was ever opened |
| retrieved but not used | a gold file was opened, but none was cited in the answer (or no answer could be parsed) |
| wrong reasoning | a gold file was cited, and the answer was still graded wrong |

`verification false negative` (the change was right but the tests said otherwise) and `flawed task` (the
task or its gold answer is wrong) need a person, so they come only from review.
"""

from __future__ import annotations

import csv
import math
import random
from collections import Counter, defaultdict
from pathlib import Path
from typing import Any

CAUSES = ("retrieval miss", "retrieved but not used", "wrong reasoning", "edit failure", "environment failure",
          "verification false negative", "flawed task")

FAIL_BELOW = 0.5


def failed(row: dict[str, Any]) -> bool:
    """Graded and below the threshold. Ungraded runs (T2 without a judge) are neither."""
    s = row.get("score")
    return isinstance(s, (int, float)) and not math.isnan(s) and s < FAIL_BELOW


def attribute(row: dict[str, Any]) -> tuple[str, str] | None:
    """(cause, reason) for a failed run; None when the run did not fail."""
    if not failed(row):
        return None
    grade = row.get("grade") or {}
    err = row.get("error") or ""
    if "exception" in grade or (err and "budget" not in err):
        return "environment failure", (err or "the grader raised")[:200]
    if row.get("class") == "T6":
        return "edit failure", "the task's tests did not pass on the agent's change"
    ctx = row.get("context") or {}
    explored, cited = ctx.get("explored_recall"), ctx.get("cited_recall")
    if not explored:
        budget = " before the budget ran out" if "budget" in err else ""
        return "retrieval miss", f"no gold file was opened{budget}"
    if not cited:
        return "retrieved but not used", "a gold file was opened but not cited in the answer"
    return "wrong reasoning", "a gold file was cited but the answer was graded wrong"


def annotate(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Adds `failure: {cause, reason}` to failed rows (in place) and returns the rows."""
    for r in rows:
        a = attribute(r)
        if a:
            r["failure"] = {"cause": a[0], "reason": a[1]}
    return rows


def _key(r: dict[str, Any]) -> str:
    return f"{r['task_id']}|{r['profile']}|{r['harness']}|{r['seed']}"


def review_sample(rows: list[dict[str, Any]], out: Path, per_config: int = 10, seed: int = 0) -> Path:
    """Writes `review.csv`: up to `per_config` failed runs per configuration, stratified by cause, for a
    person to fill in `reviewed_cause` (one of CAUSES) and `note`."""
    rng = random.Random(seed)
    by_cfg: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for r in annotate(rows):
        if "failure" in r:
            by_cfg[f"{r['profile']} · {r['harness']}"][r["failure"]["cause"]].append(r)
    picked: list[dict[str, Any]] = []
    for causes in by_cfg.values():
        pools = [rng.sample(v, len(v)) for _, v in sorted(causes.items())]
        n = 0
        while n < per_config and any(pools):
            for pool in pools:
                if pool and n < per_config:
                    picked.append(pool.pop())
                    n += 1
    out.mkdir(parents=True, exist_ok=True)
    path = out / "review.csv"
    with open(path, "w", newline="") as f:
        w = csv.writer(f)
        w.writerow(["key", "task_id", "profile", "harness", "seed", "auto_cause", "auto_reason", "trace",
                    "reviewed_cause", "note"])
        for r in picked:
            w.writerow([_key(r), r["task_id"], r["profile"], r["harness"], r["seed"], r["failure"]["cause"],
                        r["failure"]["reason"], r.get("trace", ""), "", ""])
    return path


def apply_review(rows: list[dict[str, Any]], review: Path) -> dict[str, Any]:
    """Overrides automatic causes with reviewed ones. Returns the agreement on reviewed rows."""
    reviewed: dict[str, str] = {}
    with open(review, newline="") as f:
        for rec in csv.DictReader(f):
            cause = (rec.get("reviewed_cause") or "").strip()
            if cause:
                if cause not in CAUSES:
                    raise ValueError(f"{review}: unknown cause {cause!r} for {rec['key']}; use one of {CAUSES}")
                reviewed[rec["key"]] = cause
    agree = n = 0
    for r in annotate(rows):
        k = _key(r)
        if k in reviewed and "failure" in r:
            n += 1
            agree += reviewed[k] == r["failure"]["cause"]
            r["failure"] = {"cause": reviewed[k], "reason": "reviewed", "auto_cause": r["failure"]["cause"]}
    return {"reviewed": n, "agreement": (agree / n) if n else None}


def table(rows: list[dict[str, Any]]) -> list[str]:
    """Markdown: failures per configuration by primary cause."""
    counts: dict[str, Counter] = defaultdict(Counter)
    totals: Counter = Counter()
    for r in annotate(rows):
        cfg = f"{r['profile']} · {r['harness']}"
        totals[cfg] += 1
        if "failure" in r:
            counts[cfg][r["failure"]["cause"]] += 1
    head = "| Configuration | Runs | Failed | " + " | ".join(c.capitalize() for c in CAUSES) + " |"
    md = [head, "|" + "---|" * (3 + len(CAUSES))]
    for cfg in sorted(totals):
        c = counts[cfg]
        md.append(f"| {cfg} | {totals[cfg]} | {sum(c.values())} | " + " | ".join(str(c[k]) for k in CAUSES) + " |")
    return md
