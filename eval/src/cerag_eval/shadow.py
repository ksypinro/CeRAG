"""The shadow gate (BP-33; release-stage gate 1 to 2, requirement.md Section 17.3, REL-010).

Inputs are the rows `cerag shadow history` writes per repository (`B2.perquery.jsonl`, `B4…`, and
`load.json`), optionally `cerag shadow replay`'s captured-session rows.

| Criterion | Passes when |
|---|---|
| Shadow recall of developer-touched files | CERAG's recall@k of the files each pull request touched is at least `RECALL_TARGET` (0.60, proposed in BP-33 for review: the requirement leaves the target open), and not significantly below the grep baseline's (the paired interval's upper bound is at or above zero under all three seeds) |
| Citation validity | every citation CERAG returned validated (100%) |
| Latency at shadow load | p95 of the lexical profile under concurrent replay within the search objective (500 ms, NFR-001); the hosted profile's latency is reported, its rule waived while models are reached through OpenRouter |
| Access-control parity | the permission parity suite (`crates/cerag-server/tests/parity.rs`) passed in the same `make check`; this report records it, it cannot run it |

The verdict is **GO** when every criterion passes for the profile that ships, **NO-GO** otherwise.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from statistics import fmean
from typing import Any

from .stats import paired

RECALL_TARGET = 0.60
SEEDS = (0, 1, 2)
LATENCY_P95_MS = 500.0


def _rows(p: Path) -> list[dict[str, Any]]:
    return [json.loads(l) for l in p.read_text().splitlines() if l.strip()] if p.exists() else []


@dataclass
class Profile:
    name: str
    rows: list[dict[str, Any]]
    summaries: list[dict[str, Any]]

    @property
    def recall(self) -> float:
        return fmean(r["recall_cerag"] for r in self.rows) if self.rows else float("nan")

    @property
    def baseline(self) -> float:
        return fmean(r["recall_grep"] for r in self.rows) if self.rows else float("nan")

    def comparisons(self):
        key = lambda r: f"{r.get('repo', '')}:{r['commit']}"  # noqa: E731
        a = {key(r): r["recall_grep"] for r in self.rows}
        b = {key(r): r["recall_cerag"] for r in self.rows}
        return [paired(a, b, seed=s) for s in SEEDS]

    @property
    def citations(self) -> tuple[int, int]:
        return (sum(s.get("citations_valid", 0) for s in self.summaries),
                sum(s.get("citations_checked", 0) for s in self.summaries))


def load(dirs: list[Path]) -> tuple[dict[str, Profile], list[dict[str, Any]]]:
    profiles: dict[str, Profile] = {}
    loads = []
    for d in dirs:
        for p in sorted(d.glob("B*.perquery.jsonl")):
            name = p.name.split(".")[0]
            rows = [{**r, "repo": d.name} for r in _rows(p)]
            summary = json.loads((d / f"{name}.json").read_text())
            prof = profiles.setdefault(name, Profile(name, [], []))
            prof.rows += rows
            prof.summaries.append({**summary, "dir": d.name})
        if (d / "load.json").exists():
            loads.append({**json.loads((d / "load.json").read_text()), "dir": d.name})
    return profiles, loads


def report(dirs: list[Path], ship: str = "B4", parity_passed: bool | None = None, latency_waiver: str | None = None,
           k: int = 10) -> tuple[str, str]:
    """The gate record (markdown) and its verdict."""
    profiles, loads = load(dirs)
    md = ["# Shadow gate (BP-33, release stage 1 to 2)", ""]
    verdicts = {}
    md += ["| Profile | Pull requests | CERAG recall@{k} | grep recall@{k} | Difference [across seeds] | Citations valid | p95 latency |".replace("{k}", str(k)),
           "|---|---|---|---|---|---|---|"]
    for name, p in sorted(profiles.items()):
        cs = p.comparisons()
        lo, hi = min(c.diff.low for c in cs), max(c.diff.high for c in cs)
        valid, checked = p.citations
        lat = [r["latency_ms"] for r in p.rows]
        lat.sort()
        p95 = lat[round((len(lat) - 1) * 0.95)] if lat else float("nan")
        md.append(f"| {name} | {len(p.rows)} | {p.recall:.3f} | {p.baseline:.3f} | {cs[0].diff.mean:+.3f} [{lo:+.3f}, {hi:+.3f}] "
                  f"(MDE {cs[0].mde:.3f}) | {valid}/{checked} | {p95:.0f} ms |")
        recall_ok = p.recall >= RECALL_TARGET and all(c.diff.high >= 0 for c in cs)
        verdicts[name] = {"recall": recall_ok, "citations": checked > 0 and valid == checked}
    md += ["", "By repository:", "", "| Repository | Profile | Pull requests | CERAG | grep |", "|---|---|---|---|---|"]
    for name, p in sorted(profiles.items()):
        for s in p.summaries:
            md.append(f"| {s['dir']} | {name} | {s['prs']} | {s['recall_cerag']:.3f} | {s['recall_grep']:.3f} |")
    load_ok = None
    if loads:
        md += ["", "Shadow load (the lexical profile's queries replayed concurrently):", "",
               "| Repository | Threads | Queries | qps | p50 | p95 |", "|---|---|---|---|---|---|"]
        for l in loads:
            md.append(f"| {l['dir']} | {l['threads']} | {l['queries']} | {l['qps']:.1f} | {l['latency_ms']['p50']:.0f} ms | "
                      f"{l['latency_ms']['p95']:.0f} ms |")
        load_ok = all(l["latency_ms"]["p95"] <= LATENCY_P95_MS for l in loads)
    shipped = verdicts.get(ship, {})
    criteria = [
        ("Shadow recall of developer-touched files (target proposed here)", shipped.get("recall"),
         f"{ship}: recall@{k} at least {RECALL_TARGET} and not significantly below grep"),
        ("Citation validity 100%", shipped.get("citations"), f"{ship}: every returned citation validated"),
        ("Latency objectives at shadow load", load_ok,
         f"lexical profile p95 within {LATENCY_P95_MS:.0f} ms under concurrent replay"
         + (f"; the hosted profile's latency rule waived {latency_waiver}" if latency_waiver else "")),
        ("Access-control parity, zero leaks", parity_passed,
         "`crates/cerag-server/tests/parity.rs` in the same `make check`"),
    ]
    md += ["", "## Criteria", "", "| Criterion | Result | Basis |", "|---|---|---|"]
    for c, ok, basis in criteria:
        md.append(f"| {c} | {'pass' if ok else ('not measured' if ok is None else 'fail')} | {basis} |")
    verdict = "GO" if all(ok for _, ok, _ in criteria) else "NO-GO"
    md[1:1] = ["", f"**Verdict for profile {ship}: {verdict}.**", ""]
    return "\n".join(md) + "\n", verdict
