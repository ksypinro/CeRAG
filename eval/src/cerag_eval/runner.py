"""Runs tasks × profiles × harnesses × seeds and grades each run (EVAL-001).

Each run gets a workspace holding only the base snapshot. Read-only classes share one workspace per
task; code-change runs get a fresh copy. Every run writes a trace, and one result row per run goes to
`results.jsonl`.
"""

from __future__ import annotations

import json
import shutil
import time
import traceback
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from pathlib import Path
from threading import Lock, RLock
from typing import Any

from . import env as envmod
from .adapters import Adapter
from .grading import Grade, context_metrics, detect_shortcuts, grade_t1, grade_t2, grade_t3, grade_t6
from .model import ModelClient
from .profiles import PROFILES, Profile
from .tasks import TaskRecord
from .trace import Trace
from .workspace import mirror, snapshot, workspace_diff


@dataclass
class RunSpec:
    tasks: list[TaskRecord]
    profiles: list[str]
    adapters: dict[str, Adapter]
    seeds: int
    out_dir: Path
    judge: ModelClient | None = None
    workers: int = 1
    cache: Path | None = None
    extra_row: dict[str, Any] = field(default_factory=dict)


class _Workspaces:
    def __init__(self, root: Path, cache: Path | None):
        self.root = root
        self.cache = cache
        self.lock = RLock()
        self.mirrors: dict[str, Path] = {}

    def _mirror(self, repo: str) -> Path:
        with self.lock:
            if repo not in self.mirrors:
                self.mirrors[repo] = mirror(repo, self.cache) if self.cache else mirror(repo)
            return self.mirrors[repo]

    def shared(self, task: TaskRecord) -> Path:
        dest = self.root / "shared" / task.id
        with self.lock:
            if not (dest / ".git").exists():
                snapshot(self._mirror(task.repo), task.base_commit, dest)
        return dest

    def fresh(self, task: TaskRecord, tag: str) -> Path:
        return snapshot(self._mirror(task.repo), task.base_commit, self.root / "runs" / f"{task.id}.{tag}")


def grade(task: TaskRecord, trace: Trace, workspace: Path, judge: ModelClient | None,
          ws: _Workspaces | None = None) -> Grade:
    if task.task_class in ("T1", "T4", "T5"):
        return grade_t1(task, trace.answer)
    if task.task_class == "T2":
        return grade_t2(task, trace.answer, workspace, judge)
    if task.task_class == "T3":
        return grade_t3(task, trace.answer)
    # T6: build the environment from a clean base snapshot, then run the task's tests on the agent's tree.
    assert task.environment is not None
    base = ws.shared(task) if ws else workspace
    tag = envmod.build_image(task.environment, base)
    tests = list(task.tests.get("fail_to_pass", [])) + list(task.tests.get("pass_to_pass", []))
    run = envmod.run_tests(tag, task.environment, workspace, tests)
    g = grade_t6(task, run.passed, run.failed)
    g.details["diff_lines"] = len(workspace_diff(workspace).splitlines())
    return g


def run_one(spec: RunSpec, ws: _Workspaces, task: TaskRecord, profile: Profile, harness: str,
            adapter: Adapter, seed: int) -> dict[str, Any]:
    trace = Trace(task_id=task.id, profile=profile.name, harness=harness, seed=seed)
    row: dict[str, Any] = {"task_id": task.id, "class": task.task_class, "profile": profile.name,
                           "harness": harness, "seed": seed, "strata": task.strata, **spec.extra_row}
    workspace = None
    try:
        workspace = ws.fresh(task, f"{profile.name}.{harness}.s{seed}") if task.task_class == "T6" \
            else ws.shared(task)
        adapter.run(task, profile, workspace, trace)
        trace.finished = time.time()
        g = grade(task, trace, workspace, spec.judge, ws)
        row.update(score=g.score, grade=g.details)
    except Exception as e:  # a failed run scores zero and is reported, never dropped
        trace.finished = time.time()
        trace.error = trace.error or f"{type(e).__name__}: {e}"
        row.update(score=0.0, grade={"exception": traceback.format_exc()[-2000:]})
    row.update(
        context=context_metrics(task, trace, workspace) if workspace else {},
        shortcut_flags=detect_shortcuts(trace, workspace) if workspace else [],
        tool_calls=len(trace.events), input_tokens=trace.input_tokens, output_tokens=trace.output_tokens,
        cost_usd=trace.cost_usd, wall_s=round(trace.wall_s, 2), error=trace.error,
        trace=str(trace.write(spec.out_dir / "traces")),
    )
    if task.task_class == "T6" and workspace is not None:
        shutil.rmtree(workspace, ignore_errors=True)
    return row


def run(spec: RunSpec) -> Path:
    spec.out_dir.mkdir(parents=True, exist_ok=True)
    ws = _Workspaces(spec.out_dir / "workspaces", spec.cache)
    jobs = [(t, PROFILES[p], h, a, s) for t in spec.tasks for p in spec.profiles
            for h, a in spec.adapters.items() for s in range(spec.seeds)]
    results = spec.out_dir / "results.jsonl"
    lock = Lock()
    with open(results, "a") as out, ThreadPoolExecutor(max_workers=spec.workers) as pool:
        def job(args):
            row = run_one(spec, ws, *args)
            with lock:
                out.write(json.dumps(row, sort_keys=True, default=str) + "\n")
                out.flush()
            return row
        list(pool.map(job, jobs))
    return results
