"""The context-rot test (EVAL-078, BP-32): with the task held fixed, the context grows with realistic
distractors from the same repository, and success is plotted against context size per model. The
largest size at which a model keeps its success is its effective-context ceiling (CON-070).

**Task.** A query from the repository-level set (a function's doc comment, removed from the code) and
a context of numbered code excerpts: the gold function and distractor functions from the same
repository, the most similar ones first (they share the most words with the query), then others. The
model answers with the number of the excerpt the query describes. The gold excerpt's position is drawn
by a seeded hash, so it moves through the context.

**Sizes.** The context is filled to each size in `SIZES` (tokens, estimated at three characters each).

**Ceiling.** The largest size whose success is at least `RETAIN` (90%) of the success at the smallest
size, with its Wilson interval.

BP-32 built and tested the harness with a scripted model; the runs with real models were not made
(offline only, decided 2026-11-19). `plan()` prints the tokens and cost a run would take.
"""

from __future__ import annotations

import hashlib
import json
import re
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable

from .model import ModelClient
from .report import cost_quality_svg
from .stats import wilson

SIZES = (2_000, 8_000, 32_000, 128_000)
RETAIN = 0.9
CHARS_PER_TOKEN = 3
EXCERPT_LINES = 40
FN = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:const\s+|async\s+|unsafe\s+)*fn\s+\w+")

SYSTEM = ("You are given numbered code excerpts from one repository and a description of one function. "
          "Answer with only the number of the excerpt that defines the function described.")


@dataclass
class Excerpt:
    path: str
    line: int
    text: str


def _words(s: str) -> set[str]:
    return {w.lower() for w in re.findall(r"[A-Za-z][A-Za-z0-9]{2,}", s)}


def excerpts(repo: Path, max_files: int = 2_000) -> list[Excerpt]:
    """Function excerpts from the repository: each `fn` with the lines after it."""
    out = []
    for f in sorted(repo.rglob("*.rs"))[:max_files]:
        lines = f.read_text(errors="replace").splitlines()
        rel = f.relative_to(repo).as_posix()
        for i, l in enumerate(lines):
            if FN.match(l):
                out.append(Excerpt(rel, i + 1, "\n".join(lines[i:i + EXCERPT_LINES])))
    return out


def _excerpt_at(repo: Path, path: str, line: int) -> Excerpt:
    lines = (repo / path).read_text(errors="replace").splitlines()
    return Excerpt(path, line, "\n".join(lines[line - 1:line - 1 + EXCERPT_LINES]))


def build(query: dict[str, Any], gold: Excerpt, pool: list[Excerpt], size: int) -> tuple[str, int]:
    """The prompt for one query at one size, and the gold excerpt's number (1-based)."""
    q = _words(query["text"])
    others = [e for e in pool if not (e.path == gold.path and e.line == gold.line)]
    # The most similar distractors first: they are the realistic ones.
    others.sort(key=lambda e: (-len(q & _words(e.text)), hashlib.sha256(f"{e.path}:{e.line}".encode()).hexdigest()))
    budget = size * CHARS_PER_TOKEN - len(query["text"]) - 400
    head = lambda e: len(f"### Excerpt 0000 ({e.path}:{e.line})\n\n")  # noqa: E731
    chosen, used = [], len(gold.text) + head(gold)
    for e in others:
        if used + len(e.text) + head(e) > budget:
            break
        chosen.append(e)
        used += len(e.text) + head(e)
    slot = int(hashlib.sha256(f"{query['_id']}:{size}".encode()).hexdigest(), 16) % (len(chosen) + 1)
    chosen.insert(slot, gold)
    body = "\n\n".join(f"### Excerpt {i + 1} ({e.path}:{e.line})\n{e.text}" for i, e in enumerate(chosen))
    return f"{body}\n\n### Description\n{query['text']}\n\nWhich excerpt number defines it?", slot + 1


def answer(text: str) -> int | None:
    m = re.search(r"\d+", text)
    return int(m.group()) if m else None


def plan(queries: list[dict[str, Any]], sizes: Iterable[int] = SIZES, usd_per_mtok_in: float = 0.03) -> dict[str, Any]:
    """Tokens and cost of a run, without running it."""
    tokens = sum(sizes) * len(queries)
    return {"queries": len(queries), "sizes": list(sizes), "input_tokens": tokens,
            "usd": round(tokens * usd_per_mtok_in / 1e6, 4)}


def run(client: ModelClient, repo: Path, queries: list[dict[str, Any]], sizes: Iterable[int] = SIZES,
        pool: list[Excerpt] | None = None) -> list[dict[str, Any]]:
    """One row per query and size: success, and the tokens used."""
    pool = pool if pool is not None else excerpts(repo)
    rows = []
    for q in queries:
        gold = _excerpt_at(repo, q["path"], q["line"])
        for size in sizes:
            prompt, want = build(q, gold, pool, size)
            r = client.complete(SYSTEM, [{"role": "user", "content": prompt}], max_tokens=10)
            rows.append({"query": q["_id"], "size": size, "model": getattr(client, "model", "?"),
                         "success": float(answer(r.text) == want), "input_tokens": r.input_tokens})
    return rows


def ceiling(rows: list[dict[str, Any]]) -> dict[str, Any]:
    """Success per size with Wilson intervals, and the largest size that keeps `RETAIN` of the first."""
    by: dict[int, list[float]] = {}
    for r in rows:
        by.setdefault(r["size"], []).append(r["success"])
    curve = []
    for size in sorted(by):
        xs = by[size]
        est = wilson(int(sum(xs)), len(xs))
        curve.append({"size": size, "success": est.mean, "low": est.low, "high": est.high, "n": est.n})
    base = curve[0]["success"] if curve else 0.0
    kept = [c["size"] for c in curve if c["success"] >= RETAIN * base]
    # The ceiling is the largest size before success first drops below the bar.
    ceil = None
    for c in curve:
        if c["success"] >= RETAIN * base:
            ceil = c["size"]
        else:
            break
    return {"curve": curve, "ceiling_tokens": ceil, "sizes_kept": kept}


def write(rows: list[dict[str, Any]], out: Path) -> dict[str, Any]:
    out.mkdir(parents=True, exist_ok=True)
    c = ceiling(rows)
    (out / "context_rot.json").write_text(json.dumps(c, indent=2))
    pts = [(f"{p['size'] // 1000}k", p["size"] / 1000, p["success"]) for p in c["curve"]]
    svg = cost_quality_svg(pts).replace("mean cost per task (USD)", "context (thousand tokens)").replace(
        ">success<", ">success<")
    (out / "context_rot.svg").write_text(svg)
    return c
