"""Replay of recorded runs (BP-57): check a fix without paying for the run again.

Three modes, all free:

- `tools`: `cerag replay <bundle>` re-executes the recorded tool calls against the current build and
  reports every result that changed. It lives in the binary.
- `model`: the agent loop runs again with the model served from the bundle's cassette and the tools
  executed for real. If nothing the model sees has changed, the run is reproduced exactly and is graded
  again. At the first request that was never recorded the replay stops and reports the divergence:
  the turn, the tool whose result changed, and the difference. Only runs of the in-house shell harness
  can be replayed this way, because external CLIs call their model themselves.
- `retrieval`: the search and symbol queries the agent issued are run again, optionally with argument
  overrides or another `cerag` binary, and graded against the task's gold files. One paid run thereby
  gives retrieval metrics for any configuration.
"""

from __future__ import annotations

import json
import os
import subprocess
import time
from pathlib import Path
from typing import Any

from . import cerag_tools
from .adapters import ShellHarnessAdapter, cerag_home
from .grading import context_metrics, normalise_path
from .model import Prices
from .profiles import PROFILES
from .recorder import Bundle, Divergence, ReplayClient
from .tasks import TaskRecord
from .trace import Trace

RETRIEVAL_TOOLS = ("search", "symbol")


def _workspace(manifest: dict[str, Any], workspace: Path | None) -> Path:
    ws = Path(workspace or manifest.get("workspace") or "")
    if not ws.is_dir():
        raise RuntimeError(f"the run's workspace {ws} is missing; pass --workspace with the repository at the "
                           "task's base commit")
    return ws


def replay_model(bundle: Bundle, workspace: Path | None = None, record: Path | None = None) -> dict[str, Any]:
    """Re-runs a recorded shell-harness run with the model served from the cassette."""
    from .runner import grade

    manifest, recorded = bundle.manifest(), bundle.result()
    if manifest.get("harness") != "shell":
        raise RuntimeError(f"model replay needs a run of the shell harness; this is `{manifest.get('harness')}`")
    task = TaskRecord.from_dict(manifest["task"])
    profile = PROFILES[manifest["profile"]]
    ws = _workspace(manifest, workspace)
    trace = Trace(task_id=task.id, profile=profile.name, harness="shell", seed=manifest.get("seed", 0))
    if record is not None:
        trace.bundle = Bundle(record, tag=f"replay.{manifest.get('tag', task.id)}")
        trace.bundle.write_manifest(**{**manifest, "replay_of": str(bundle.dir)})
    adapter = ShellHarnessAdapter(ReplayClient(bundle, model=manifest.get("model")), prices=Prices(0.0, 0.0))
    out: dict[str, Any] = {"bundle": str(bundle.dir), "task": task.id, "mode": "model",
                           "recorded_score": recorded.get("score"), "recorded_tool_calls": recorded.get("tool_calls")}
    try:
        adapter.run(task, profile, ws, trace)
    except Divergence as d:
        out.update(status="diverged", turn=d.turn, tool_calls_before=len(trace.events), **d.detail)
        return out
    trace.finished = time.time()
    g = grade(task, trace, ws, None)
    same_answer = trace.answer == recorded.get("answer")
    out.update(status="reproduced", answer_identical=same_answer, tool_calls=len(trace.events), score=g.score,
               score_changed=g.score != recorded.get("score"), context=context_metrics(task, trace, ws))
    if trace.bundle is not None:
        trace.bundle.write_result({**out, "task_id": task.id}, trace.answer)
    return out


def _paths(response: dict[str, Any]) -> list[str]:
    out = []
    for item in response.get("results") or []:
        p = normalise_path(cerag_tools.target_path(item.get("citation", "")))
        if p and p not in out:
            out.append(p)
    return out


def _call(cerag: str, workspace: Path, home: Path, tool: str, args: dict[str, Any]) -> dict[str, Any]:
    env = {**os.environ, "CERAG_HOME": str(home), "CERAG_NO_DAEMON": "1"}
    env.pop("CERAG_RECORD", None)
    p = subprocess.run([cerag, "call", tool, json.dumps(args), "--json", "--repo", str(workspace), "--no-daemon"],
                       env=env, capture_output=True, text=True, timeout=300)
    try:
        return json.loads(p.stdout)
    except json.JSONDecodeError:
        return {"error": p.stderr.strip()[-300:] or f"exit {p.returncode}"}


def _rank(paths: list[str], gold: set[str]) -> int | None:
    for i, p in enumerate(paths, start=1):
        if p in gold:
            return i
    return None


def _score(per_query: list[list[str]], gold: set[str], k: int) -> dict[str, Any]:
    union = {p for q in per_query for p in q[:k]}
    ranks = [_rank(q[:k], gold) for q in per_query]
    return {"queries": len(per_query),
            "gold_recall": (len(union & gold) / len(gold)) if gold else None,
            "queries_with_gold": sum(r is not None for r in ranks),
            "mrr": (sum(1 / r for r in ranks if r) / len(ranks)) if ranks else None}


def replay_retrieval(bundles: list[Bundle], cerag: str | None = None, overrides: dict[str, Any] | None = None,
                     k: int = 10, workspace: Path | None = None) -> dict[str, Any]:
    """Grades the recorded retrieval queries, as recorded and as answered now, against gold files."""
    binary = cerag_tools.resolve(cerag)
    rows = []
    for b in bundles:
        manifest = b.manifest()
        gold = {normalise_path(g) for g in manifest.get("gold_files") or []}
        seen: set[str] = set()
        recorded, replayed, tokens_before, tokens_after = [], [], 0, 0
        ws = None
        for e in b.index():
            if e.get("kind") != "tool" or e.get("tool") not in RETRIEVAL_TOOLS or e["hash"] in seen:
                continue
            seen.add(e["hash"])
            x = b.tool_exchange(e["hash"])
            if not x or x.get("is_error") or (x.get("args") or {}).get("cursor"):
                continue
            ws = ws or _workspace(manifest, workspace)
            now = _call(binary, ws, cerag_home(ws), x["tool"], {**x["args"], **(overrides or {})})
            recorded.append(_paths(x["response"]))
            replayed.append(_paths(now))
            tokens_before += x["response"].get("tokens") or 0
            tokens_after += now.get("tokens") or 0
        if not recorded:
            continue
        rows.append({"bundle": b.dir.name, "task": (manifest.get("task") or {}).get("id"), "gold_files": len(gold),
                     "recorded": {**_score(recorded, gold, k), "tokens": tokens_before},
                     "replayed": {**_score(replayed, gold, k), "tokens": tokens_after}})

    def mean(side: str, key: str) -> float | None:
        vals = [r[side][key] for r in rows if r[side][key] is not None]
        return (sum(vals) / len(vals)) if vals else None

    summary = {side: {"gold_recall": mean(side, "gold_recall"), "mrr": mean(side, "mrr"),
                      "tokens": sum(r[side]["tokens"] for r in rows)} for side in ("recorded", "replayed")}
    return {"mode": "retrieval", "k": k, "overrides": overrides or {}, "cerag": binary, "runs": len(rows),
            "summary": summary, "rows": rows}


def replay_tools(bundle: Bundle, workspace: Path | None = None, cerag: str | None = None) -> dict[str, Any]:
    """Runs `cerag replay` on a bundle, against the run's workspace and its private index."""
    ws = _workspace(bundle.manifest(), workspace)
    env = {**os.environ, "CERAG_HOME": str(cerag_home(ws)), "CERAG_NO_DAEMON": "1"}
    env.pop("CERAG_RECORD", None)
    p = subprocess.run([cerag_tools.resolve(cerag), "replay", str(bundle.dir), "--repo", str(ws), "--json"],
                       env=env, capture_output=True, text=True, timeout=1800)
    try:
        return {"mode": "tools", **json.loads(p.stdout)}
    except json.JSONDecodeError:
        raise RuntimeError(f"cerag replay failed: {p.stderr.strip()[-500:]}") from None
