"""Evaluation reports: tables per configuration, paired comparisons, slices and a cost-quality plot.

Every comparison is paired by task with a bootstrap confidence interval and the minimum detectable
effect (EVAL-003). Results are sliced by task class and by each stratum (EVAL-022). Cost is plotted
against quality (EVAL-071, RET-067).
"""

from __future__ import annotations

import math
from collections import defaultdict
from pathlib import Path
from statistics import fmean
from typing import Any, Iterable

from . import attribution
from .stats import bootstrap_mean, paired, per_task


def _config(r: dict[str, Any]) -> str:
    return f"{r['profile']} · {r['harness']}"


def _fmt_num(x: float | None, digits: int = 3) -> str:
    if x is None or (isinstance(x, float) and math.isnan(x)):
        return "n/a"
    return f"{x:.{digits}g}"


def _mean(xs: Iterable[Any]) -> float | None:
    vals = [x for x in xs if isinstance(x, (int, float)) and not math.isnan(x)]
    return fmean(vals) if vals else None


def cost_quality_svg(points: list[tuple[str, float, float]], width: int = 640, height: int = 360) -> str:
    """Scatter of mean cost per task (x) against success (y). Points without cost are omitted."""
    pts = [(n, c, q) for n, c, q in points if c is not None and q is not None and not math.isnan(q)]
    pad_l, pad_b, pad_t, pad_r = 70, 50, 20, 20
    if not pts:
        return (f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="80" viewBox="0 0 {width} 80">'
                '<text x="10" y="40" font-family="sans-serif" font-size="13">No cost data: prices were not '
                'configured for these runs.</text></svg>')
    xmax = max(c for _, c, _ in pts) * 1.15 or 1.0
    sx = lambda c: pad_l + c / xmax * (width - pad_l - pad_r)  # noqa: E731
    sy = lambda q: height - pad_b - q * (height - pad_b - pad_t)  # noqa: E731
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" '
           'font-family="sans-serif" font-size="12">',
           f'<rect width="{width}" height="{height}" fill="white"/>',
           f'<line x1="{pad_l}" y1="{height - pad_b}" x2="{width - pad_r}" y2="{height - pad_b}" stroke="#333"/>',
           f'<line x1="{pad_l}" y1="{pad_t}" x2="{pad_l}" y2="{height - pad_b}" stroke="#333"/>']
    for q in (0, 0.25, 0.5, 0.75, 1.0):
        out.append(f'<text x="{pad_l - 8}" y="{sy(q) + 4}" text-anchor="end">{q:.0%}</text>')
        out.append(f'<line x1="{pad_l}" y1="{sy(q)}" x2="{width - pad_r}" y2="{sy(q)}" stroke="#ddd"/>')
    for i in range(5):
        c = xmax * i / 4
        out.append(f'<text x="{sx(c)}" y="{height - pad_b + 18}" text-anchor="middle">${c:.2f}</text>')
    out.append(f'<text x="{(width + pad_l) / 2}" y="{height - 10}" text-anchor="middle">mean cost per task (USD)</text>')
    out.append(f'<text x="16" y="{(height - pad_b) / 2}" transform="rotate(-90 16 {(height - pad_b) / 2})" '
               'text-anchor="middle">success</text>')
    for name, c, q in pts:
        out.append(f'<circle cx="{sx(c):.1f}" cy="{sy(q):.1f}" r="5" fill="#2148B0"/>')
        out.append(f'<text x="{sx(c) + 8:.1f}" y="{sy(q) - 6:.1f}">{name}</text>')
    out.append("</svg>")
    return "\n".join(out)


def efficiency(rows: list[dict[str, Any]]) -> list[str]:
    """Prompt-cache hit rate (NFR-094) and tokens of tool definitions plus tool results per successful task
    (NFR-095), with cost per successful task, per configuration (BP-27). A run succeeds when it scores at
    least the attribution threshold."""
    by_cfg: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in rows:
        by_cfg[_config(r)].append(r)
    md = ["| Configuration | Prompt-cache hit rate | Tool tokens per successful task | "
          "Cost per successful task | Successful runs |", "|---|---|---|---|---|"]
    for cfg, rs in sorted(by_cfg.items()):
        inp = sum(r.get("input_tokens", 0) for r in rs)
        cached = sum(r.get("cache_read_tokens", 0) for r in rs)
        ok = [r for r in rs if r.get("score", 0) >= attribution.FAIL_BELOW]
        tool_tokens = sum(r.get("tool_definition_tokens", 0) + r.get("tool_result_tokens", 0) for r in ok)
        costs = [r.get("cost_usd") for r in rs]
        cost = None if any(c is None for c in costs) else sum(costs)
        md.append("| {} | {} | {} | {} | {} |".format(
            cfg, "n/a" if inp == 0 else f"{cached / inp:.1%}",
            "n/a" if not ok else f"{tool_tokens / len(ok):,.0f}",
            "n/a" if not ok or cost is None else f"${cost / len(ok):.3f}", len(ok)))
    return md


def frontier(rows: list[dict[str, Any]], production: str | None = None) -> list[str]:
    """The cost-quality frontier per task class (NFR-091): each configuration's mean cost and success,
    whether no other configuration is both cheaper and better (`frontier`), and the production
    configuration marked."""
    md = ["| Task class | Configuration | Success | Cost per task | On the frontier |", "|---|---|---|---|---|"]
    classes: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for r in rows:
        classes[r.get("class", "?")][_config(r)].append(r)
    for cls, cfgs in sorted(classes.items()):
        pts = []
        for cfg, rs in cfgs.items():
            success = fmean(per_task((r["task_id"], r["score"]) for r in rs).values())
            pts.append((cfg, _mean(r.get("cost_usd") for r in rs), success))
        for cfg, cost, success in sorted(pts, key=lambda p: (p[1] is None, p[1] or 0.0)):
            dominated = cost is not None and any(
                c is not None and c <= cost and s >= success and (c < cost or s > success)
                for other, c, s in pts if other != cfg)
            mark = " ★ production" if production and cfg.split(" · ")[0] == production else ""
            md.append(f"| {cls} | {cfg}{mark} | {success:.1%} | {'n/a' if cost is None else f'${cost:.3f}'} | "
                      f"{'no' if dominated or cost is None else 'yes'} |")
    return md


def build_report(rows: list[dict[str, Any]], baseline: str = "B0", title: str = "Evaluation report",
                 notes: list[str] | None = None, review_stats: dict[str, Any] | None = None,
                 production: str | None = None) -> tuple[str, str]:
    """Returns (markdown, svg)."""
    by_cfg: dict[str, list[dict[str, Any]]] = defaultdict(list)
    for r in rows:
        by_cfg[_config(r)].append(r)
    md = [f"# {title}", ""]
    if notes:
        md += [*(f"> {n}" for n in notes), ""]
    tasks = {r["task_id"] for r in rows}
    md += [f"Tasks: {len(tasks)} · runs: {len(rows)} · configurations: {len(by_cfg)}", ""]

    md += ["## Results by configuration", "",
           "| Configuration | Tasks | Success (95% CI) | Explored recall | Explored precision | Cited precision | "
           "Tool calls | Tokens | Cost per task | Errors | Shortcut flags |",
           "|---|---|---|---|---|---|---|---|---|---|---|"]
    points = []
    task_scores: dict[str, dict[str, float]] = {}
    for cfg, rs in sorted(by_cfg.items()):
        scores = per_task((r["task_id"], r["score"]) for r in rs)
        task_scores[cfg] = scores
        est = bootstrap_mean(scores.values())
        cost = _mean(r.get("cost_usd") for r in rs)
        points.append((cfg, cost, est.mean))
        md.append("| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |".format(
            cfg, est.n, est.fmt(),
            _fmt_num(_mean(r["context"].get("explored_recall") for r in rs)),
            _fmt_num(_mean(r["context"].get("explored_precision") for r in rs)),
            _fmt_num(_mean(r["context"].get("cited_precision") for r in rs)),
            _fmt_num(_mean(r.get("tool_calls") for r in rs)),
            _fmt_num(_mean((r.get("input_tokens", 0) + r.get("output_tokens", 0)) for r in rs), 4),
            "n/a" if cost is None else f"${cost:.3f}",
            sum(1 for r in rs if r.get("error")),
            sum(1 for r in rs if r.get("shortcut_flags"))))
    md.append("")

    md += ["## Paired comparisons against the baseline", "",
           "Difference in success on shared tasks, configuration minus baseline (same harness).", "",
           "| Configuration | Baseline | Shared tasks | Difference (95% CI) | Minimum detectable effect |",
           "|---|---|---|---|---|"]
    any_cmp = False
    for cfg, scores in sorted(task_scores.items()):
        prof, harness = cfg.split(" · ")
        base_cfg = f"{baseline} · {harness}"
        if prof == baseline or base_cfg not in task_scores:
            continue
        c = paired(task_scores[base_cfg], scores)
        any_cmp = True
        md.append(f"| {cfg} | {base_cfg} | {c.shared_tasks} | {c.diff.fmt()} | "
                  f"{'n/a' if math.isnan(c.mde) else f'{c.mde:.1%}'} |")
    if not any_cmp:
        md.append("| No comparable configurations in these runs | | | | |")
    md.append("")

    md += ["## Slices", ""]
    slice_keys = sorted({k for r in rows for k in r.get("strata", {})} | {"class"})
    for key in slice_keys:
        md += [f"### By {key}", "", "| Configuration | " + key + " | Tasks | Success (95% CI) |", "|---|---|---|---|"]
        for cfg, rs in sorted(by_cfg.items()):
            groups: dict[str, list[dict[str, Any]]] = defaultdict(list)
            for r in rs:
                groups[r["class"] if key == "class" else r.get("strata", {}).get(key, "unknown")].append(r)
            for g, grs in sorted(groups.items()):
                est = bootstrap_mean(per_task((r["task_id"], r["score"]) for r in grs).values())
                md.append(f"| {cfg} | {g} | {est.n} | {est.fmt()} |")
        md.append("")

    md += ["## Failure attribution", "",
           f"Primary cause of each run that scored below {attribution.FAIL_BELOW:.0%} (EVAL-005). Automatic unless "
           "reviewed; `review.csv` in the run directory overrides reviewed runs.", "",
           *attribution.table(rows), ""]
    if review_stats and review_stats.get("reviewed"):
        md += [f"Reviewed by hand: {review_stats['reviewed']} runs; automatic cause agreed on "
               f"{review_stats['agreement']:.0%}.", ""]

    md += ["## Cost and quality", "", "![Cost against success](cost_quality.svg)", "",
           "### Frontier by task class", "", *frontier(rows, production), "",
           "### Efficiency", "", *efficiency(rows), ""]
    flagged = [r for r in rows if r.get("shortcut_flags")]
    if flagged:
        md += ["## Shortcut flags to review", "", "| Task | Configuration | Seed | Flags |", "|---|---|---|---|"]
        for r in flagged:
            md.append(f"| {r['task_id']} | {_config(r)} | {r['seed']} | {'; '.join(r['shortcut_flags'])[:300]} |")
        md.append("")
    return "\n".join(md), cost_quality_svg(points)


def write_report(rows: list[dict[str, Any]], out_dir: Path, **kw: Any) -> Path:
    out_dir.mkdir(parents=True, exist_ok=True)
    review = out_dir / "review.csv"
    if review.exists() and "review_stats" not in kw:
        kw["review_stats"] = attribution.apply_review(rows, review)
    md, svg = build_report(rows, **kw)
    (out_dir / "cost_quality.svg").write_text(svg)
    path = out_dir / "report.md"
    path.write_text(md)
    return path
