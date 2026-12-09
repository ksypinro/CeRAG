"""Offline horizon reports over evaluation results. No workspace or model is opened."""

from __future__ import annotations

import argparse
import json
import math
from collections import defaultdict
from typing import Any, Iterable

from .attribution import FAIL_BELOW
from .stats import per_task, task_horizons
from .tasks import load_tasks, read_jsonl


def report_horizons(
    rows: Iterable[dict[str, Any]], durations: dict[str, float], iterations: int = 1000,
) -> list[dict[str, Any]]:
    groups: dict[tuple[str, str, str], list[dict[str, Any]]] = defaultdict(list)
    for row in rows:
        groups[(row["profile"], row["harness"], row.get("model") or "")].append(row)
    reports = []
    for (profile, harness, model), runs in sorted(groups.items()):
        minutes_by_task: dict[str, float] = {}
        outcomes: list[tuple[str, float]] = []
        for row in runs:
            task_id, score = row["task_id"], row.get("score")
            minutes = row.get("human_minutes", durations.get(task_id))
            if (
                row.get("shortcut_flags") or not isinstance(score, (int, float)) or not math.isfinite(score)
                or isinstance(minutes, bool) or not isinstance(minutes, (int, float)) or not 0 < minutes < math.inf
            ):
                continue
            if minutes_by_task.setdefault(task_id, minutes) != minutes:
                raise ValueError(f"conflicting estimates for {task_id}")
            outcomes.append((task_id, float(score >= FAIL_BELOW)))
        rates = per_task(outcomes)
        reports.append({
            "profile": profile, "harness": harness, "model": model or None,
            "score_threshold": FAIL_BELOW, "excluded_runs": len(runs) - len(outcomes),
            **task_horizons(((minutes_by_task[t], rates[t]) for t in sorted(rates)), iterations),
        })
    return reports


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", nargs="+", help="existing runner results.jsonl files")
    parser.add_argument("--tasks", action="append", default=[], help="task JSONL for older runner results")
    parser.add_argument("--iterations", type=int, default=1000)
    args = parser.parse_args()
    durations = {t.id: t.human_minutes for t in load_tasks(args.tasks) if t.human_minutes is not None}
    rows = (row for path in args.results for row in read_jsonl(path))
    print(json.dumps(report_horizons(rows, durations, args.iterations), indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
