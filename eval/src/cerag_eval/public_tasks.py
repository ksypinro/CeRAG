"""Public T1 and T3 tasks for the BP-58 live run, built offline from local clones.

- **T1** (navigation): the SWE-bench Lite issues in `eval/data/swebench/issues.jsonl` (29 issues from
  pytest, pylint and requests). The gold is the file the reference fix changed; the gold range covers the
  whole file at the base commit, so the grade is the file hit at 5 (the line hit is not informative).
- **T3** (impact analysis): commits in the same repositories' history that change the signature of a
  Python function and change other Python files with it. The task names the old and new signature; the
  gold is every Python file the commit changed, tests included. The base is the commit's parent.

Everything is read from the local clones under `eval/data/swebench/repos/` with lazy fetching turned off,
so building the tasks downloads nothing. Only public repositories are used (the BP-58 approval).
"""

from __future__ import annotations

import json
import os
import re
import subprocess
from pathlib import Path
from typing import Any, Iterator

from .miner import is_test_path

ROOT = Path(__file__).resolve().parents[3]
ISSUES = ROOT / "eval" / "data" / "swebench" / "issues.jsonl"
REPOS = ROOT / "eval" / "data" / "swebench" / "repos"
_DEF = re.compile(r"^[-+](\s*)(?:async\s+)?def\s+([A-Za-z_][A-Za-z0-9_]*)\s*\((.*)$")


def _git(repo: Path, *args: str) -> str:
    env = {**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_TERMINAL_PROMPT": "0"}
    p = subprocess.run(["git", "-C", str(repo), "-c", "core.hooksPath=/dev/null", *args],
                       capture_output=True, text=True, env=env)
    if p.returncode:
        raise RuntimeError(f"git {' '.join(args[:2])} failed: {p.stderr.strip()[:200]}")
    return p.stdout


def local_repo(repo: str) -> Path:
    """The local clone for `owner/name` or `github.com/owner/name`."""
    return REPOS / repo.rstrip("/").split("/")[-1]


def t1_tasks(issues: Path = ISSUES) -> list[dict[str, Any]]:
    out = []
    for line in issues.read_text().splitlines():
        r = json.loads(line)
        repo = local_repo(r["repo"])
        gold = []
        for path in r["gold"]:
            n = len(_git(repo, "show", f"{r['base_commit']}:{path}").splitlines())
            gold.append({"path": path, "start_line": 1, "end_line": max(n, 1)})
        out.append({
            "id": f"t1-{r['_id']}", "class": "T1", "repo": f"github.com/{r['repo']}",
            "base_commit": r["base_commit"],
            "task": "Find the code that has to change to resolve this issue.\n\n" + r["text"].strip(),
            "gold_context": gold,
            "strata": {"source": "swebench-lite", "repo": r["repo"]},
            "created_from": {"swebench": r["_id"], "created_at": r.get("created_at")},
        })
    return out


def _signature(lines: list[str], i: int) -> str:
    """The `def` line at `i`, joined with its continuation lines up to the colon."""
    parts = [lines[i][1:].strip()]
    j = i + 1
    while not parts[-1].rstrip().endswith(":") and j < len(lines) and lines[j][:1] in "-+ " and j - i < 12:
        if lines[j][:1] == lines[i][:1] or lines[j][:1] == " ":
            parts.append(lines[j][1:].strip())
        j += 1
    return " ".join(parts)


def signature_changes(diff: str) -> list[tuple[str, str, str, str]]:
    """(path, name, old, new) for each function whose `def` line the diff changes."""
    out = []
    path = None
    lines = diff.splitlines()
    removed: dict[str, str] = {}
    for i, line in enumerate(lines):
        if line.startswith("+++ "):
            path = line[6:] if line.startswith("+++ b/") else None
            removed = {}
            continue
        if line.startswith(("--- ", "diff ", "index ")):
            continue
        m = _DEF.match(line)
        if not (m and path):
            continue
        name = m.group(2)
        if line[0] == "-":
            removed[name] = _signature(lines, i)
        elif name in removed:
            old, new = removed.pop(name), _signature(lines, i)
            if old != new:
                out.append((path, name, old, new))
    return out


def _commits(repo: Path, limit: int) -> Iterator[str]:
    yield from _git(repo, "rev-list", "--no-merges", f"--max-count={limit}", "HEAD").split()


def t3_tasks(repo_name: str, want: int, scan: int = 4000) -> list[dict[str, Any]]:
    """Up to `want` T3 tasks from the newest `scan` commits of `owner/name`, newest first."""
    repo = local_repo(repo_name)
    out: list[dict[str, Any]] = []
    for sha in _commits(repo, scan):
        if len(out) >= want:
            break
        try:
            parent = _git(repo, "rev-parse", f"{sha}^").strip()
            files = [f for f in _git(repo, "diff", "--name-only", parent, sha).split() if f.endswith(".py")]
            if not 2 <= len(files) <= 8:
                continue
            changes = signature_changes(_git(repo, "diff", "--no-color", "-U0", parent, sha, "--", *files))
        except RuntimeError:
            continue  # a commit whose contents are not local: skipped, never fetched
        changes = [c for c in changes if not is_test_path(c[0]) and not c[1].startswith("__")]
        if len(changes) != 1:
            continue  # one signature change per task keeps the question unambiguous
        path, name, old, new = changes[0]
        others = [f for f in files if f != path]
        try:
            # Every other gold file must mention the name at the base, so the impact is findable.
            if not all(name in _git(repo, "show", f"{parent}:{f}") for f in others):
                continue
        except RuntimeError:
            continue
        out.append({
            "id": f"t3-{repo.name}-{sha[:10]}", "class": "T3", "repo": f"github.com/{repo_name}",
            "base_commit": parent,
            "task": (f"In `{path}`, the signature of `{name}` changes.\n\nBefore: `{old}`\nAfter:  `{new}`\n\n"
                     "Which files have to change with it? Include the file that defines it and any tests."),
            "gold_affected": sorted(files),
            "strata": {"source": "history-signature-change", "repo": repo_name},
            "created_from": {"commit": sha},
        })
    return out


def build(out: Path, t3_per_repo: int = 7) -> dict[str, int]:
    rows = t1_tasks()
    for name in ("pytest-dev/pytest", "pylint-dev/pylint", "psf/requests"):
        rows += t3_tasks(name, t3_per_repo)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("".join(json.dumps(r, sort_keys=True) + "\n" for r in rows))
    counts: dict[str, int] = {}
    for r in rows:
        counts[r["class"]] = counts.get(r["class"], 0) + 1
    return counts
