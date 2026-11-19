"""The retrieval ablation gate and the model bake-off report (BP-31: RET-036, RET-040, RET-067).

Inputs are the per-query rows `cerag eval ablate` and `cerag eval bakeoff` write. Outputs are the
decision records in `docs/eval/bp31/`.

**A layer's decision (RET-040).** A layer (B3 dense retrieval, B4 reranking, B5 graph expansion) is
compared with the profile below it, paired by query, with the bootstrap run under three seeds. It is
enabled only when:

1. for at least one task class with `min_queries` queries or more, the primary metric's interval
   excludes zero, above it, under all three seeds;
2. no task class regresses beyond the tolerance: a class whose interval lies entirely below zero and
   whose mean drops by more than `tolerance` is a regression;
3. its p95 latency and its cost per query stay within the budgets.

When the data cannot show an improvement, the simpler configuration is kept (the plan's fallback) and
the record gives the minimum detectable effect, to size the next run. Each layer is also compared with
B2, for context. The reviewer is left blank: a person signs each record.

**Qualification of a self-hosted model (exit criterion).** An open-weight embedding model qualifies
for air-gapped use when its licence allows commercial use, its input limit is at least 512 tokens, its
int8 index (rescored) loses at most 0.01 nDCG@10 against full precision, and on the public set its
nDCG@10 is not significantly below the best hosted model's or within 0.05 of it.
"""

from __future__ import annotations

import json
import math
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path
from statistics import fmean
from typing import Any

from .report import cost_quality_svg
from .stats import Comparison, paired

SEEDS = (0, 1, 2)
LAYERS = (("B3", "B2", "dense retrieval"), ("B4", "B3", "cross-encoder reranking"), ("B5", "B4", "graph expansion"))
COMMERCIAL = {"Apache-2.0", "MIT", "BSD-3-Clause", "BSD-2-Clause"}


def rows(path: Path) -> list[dict[str, Any]]:
    return [json.loads(l) for l in path.read_text().splitlines() if l.strip()] if path.exists() else []


@dataclass
class ClassResult:
    cls: str
    n: int
    comparisons: list[Comparison]

    @property
    def mean(self) -> float:
        return self.comparisons[0].diff.mean

    @property
    def improves(self) -> bool:
        return all(c.diff.low > 0 for c in self.comparisons)

    def regresses(self, tolerance: float) -> bool:
        return all(c.diff.high < 0 for c in self.comparisons) and self.mean < -tolerance

    def fmt(self) -> str:
        lo = min(c.diff.low for c in self.comparisons)
        hi = max(c.diff.high for c in self.comparisons)
        mde = self.comparisons[0].mde
        return f"{self.mean:+.3f} [{lo:+.3f}, {hi:+.3f}] (MDE {mde:.3f})" if not math.isnan(mde) else f"{self.mean:+.3f}"


@dataclass
class Decision:
    layer: str
    base: str
    what: str
    metric: str
    classes: list[ClassResult]
    overall: ClassResult
    latency_p95: float
    latency_budget: float
    added_ms: tuple[float, float]
    latency_waiver: str | None
    cost_per_query: float
    cost_budget: float
    base_metric: float
    cand_metric: float
    tolerance: float
    min_queries: int
    against_b2: ClassResult | None = None
    notes: list[str] = field(default_factory=list)

    @property
    def improved(self) -> list[ClassResult]:
        return [c for c in self.classes if c.n >= self.min_queries and c.improves]

    @property
    def regressed(self) -> list[ClassResult]:
        return [c for c in self.classes if c.n >= self.min_queries and c.regresses(self.tolerance)]

    @property
    def within_budget(self) -> bool:
        latency_ok = self.latency_waiver is not None or self.latency_p95 <= self.latency_budget
        return latency_ok and self.cost_per_query <= self.cost_budget

    @property
    def verdict(self) -> str:
        if self.regressed:
            return "REJECT"
        if self.improved and self.within_budget:
            return "ENABLE"
        if self.improved:
            return "KEEP OFF (over budget)"
        return "KEEP OFF (inconclusive)"


def _by_query(rs: list[dict[str, Any]], metric: str) -> dict[str, float]:
    return {r["query"]: float(r[metric]) for r in rs}


def _compare(base: list[dict[str, Any]], cand: list[dict[str, Any]], metric: str, cls: str) -> ClassResult:
    b, c = _by_query(base, metric), _by_query(cand, metric)
    return ClassResult(cls, len(set(b) & set(c)), [paired(b, c, seed=s) for s in SEEDS])


def _p95(xs: list[float]) -> float:
    if not xs:
        return float("nan")
    xs = sorted(xs)
    return xs[round((len(xs) - 1) * 0.95)]


def _added(base: list[dict[str, Any]], cand: list[dict[str, Any]]) -> tuple[float, float]:
    """The latency a layer adds, per query: p50 and p95 of candidate minus base."""
    b = {r["query"]: r["latency_ms"] for r in base}
    d = sorted(r["latency_ms"] - b[r["query"]] for r in cand if r["query"] in b)
    if not d:
        return (float("nan"), float("nan"))
    return (d[len(d) // 2], d[round((len(d) - 1) * 0.95)])


def decide(runs: dict[str, list[dict[str, Any]]], layer: str, base: str, what: str, metric: str = "rr10",
           tolerance: float = 0.02, min_queries: int = 20, latency_budget: dict[str, float] | None = None,
           latency_waiver: str | None = None,
           cost_budget: float = 0.001) -> Decision | None:
    if layer not in runs or base not in runs:
        return None
    budgets = latency_budget or {"B3": 500.0, "B4": 1500.0, "B5": 1500.0}
    b, c = runs[base], runs[layer]
    # Task classes: the route the candidate took (the class the router gave the query).
    cls_of = {r["query"]: r.get("class") or "?" for r in c}
    groups: dict[str, list[str]] = defaultdict(list)
    for q, k in cls_of.items():
        groups[k].append(q)
    classes = []
    for k, qs in sorted(groups.items()):
        s = set(qs)
        classes.append(_compare([r for r in b if r["query"] in s], [r for r in c if r["query"] in s], metric, k))
    d = Decision(
        layer=layer, base=base, what=what, metric=metric, classes=classes,
        overall=_compare(b, c, metric, "all"),
        latency_p95=_p95([r["latency_ms"] for r in c]), latency_budget=budgets.get(layer, 1500.0),
        added_ms=_added(b, c), latency_waiver=latency_waiver,
        cost_per_query=fmean(r.get("usd", 0.0) for r in c) if c else 0.0, cost_budget=cost_budget,
        base_metric=fmean(r[metric] for r in b) if b else float("nan"),
        cand_metric=fmean(r[metric] for r in c) if c else float("nan"),
        tolerance=tolerance, min_queries=min_queries,
    )
    if "B2" in runs and base != "B2":
        d.against_b2 = _compare(runs["B2"], c, metric, "all")
    if latency_waiver:
        d.notes.append(f"The latency budget is waived: {latency_waiver}. Latency is still measured and reported: "
                       f"this layer adds p50 {d.added_ms[0]:.0f} ms and p95 {d.added_ms[1]:.0f} ms per query, "
                       "the model calls' round trips to the hosted provider from this machine.")
    elif d.latency_p95 > d.latency_budget and d.cost_per_query <= d.cost_budget and any(
            x.improves for x in classes if x.n >= min_queries):
        d.notes.append(
            f"Rule 3 fails on latency only. The layer adds p50 {d.added_ms[0]:.0f} ms and p95 {d.added_ms[1]:.0f} ms "
            "per query: its model calls' round trips to the hosted provider from this machine (the bake-off measured "
            "one query embedding at 0.5 to 1.2 s p50). A self-hosted deployment of a qualified model "
            "(bakeoff.md) is the configuration that can meet the budget; it is not measured yet, so the "
            "production profile keeps the layer off. Locally, the layer stays opt-in: it runs only for a "
            "generation with a vector layer (`cerag index --embed`) or a configured reranker.")
    degraded = sum(1 for r in c if r.get("degraded"))
    if degraded:
        d.notes.append(f"{degraded} queries ran degraded (a layer did not run); see the per-query rows")
    return d


def decision_md(d: Decision, setup: dict[str, Any]) -> str:
    md = [f"# {d.layer}: {d.what} (layer gate, RET-040)", "",
          f"**Decision: {d.verdict}.** {d.layer} ({d.what}) against {d.base}, paired by query, bootstrap under "
          f"seeds {', '.join(map(str, SEEDS))}; primary metric {d.metric} (reciprocal rank of the gold file "
          "within the top 10).", "",
          "| | Value |", "|---|---|",
          f"| {d.base} {d.metric} | {d.base_metric:.3f} |",
          f"| {d.layer} {d.metric} | {d.cand_metric:.3f} |",
          f"| Difference, all queries | {d.overall.fmt()} |"]
    if d.against_b2:
        md.append(f"| Difference against B2 | {d.against_b2.fmt()} |")
    budget = "waived" if d.latency_waiver else f"budget {d.latency_budget:.0f} ms"
    md += [f"| p95 latency | {d.latency_p95:.0f} ms ({budget}) |",
           f"| Latency added over {d.base}, per query | p50 {d.added_ms[0]:.0f} ms, p95 {d.added_ms[1]:.0f} ms |",
           f"| Cost per query | ${d.cost_per_query:.6f} (budget ${d.cost_budget:.4f}) |", "",
           "## By task class", "",
           "| Class | Queries | Difference [interval across seeds] | Improves | Regresses |",
           "|---|---|---|---|---|"]
    for c in d.classes:
        small = " (too few to decide)" if c.n < d.min_queries else ""
        md.append(f"| {c.cls} | {c.n}{small} | {c.fmt()} | {'yes' if c.improves else 'no'} | "
                  f"{'yes' if c.regresses(d.tolerance) else 'no'} |")
    md += ["", "## Rules", "",
           f"1. Improvement: at least one class with {d.min_queries} or more queries whose interval lies above "
           f"zero under all three seeds: **{', '.join(c.cls for c in d.improved) or 'none'}**.",
           f"2. No regression beyond {d.tolerance}: **{', '.join(c.cls for c in d.regressed) or 'none'}**.",
           (f"3. Cost within budget, latency budget waived: **{'yes' if d.within_budget else 'no'}**."
            if d.latency_waiver else
            f"3. Latency and cost within budget: **{'yes' if d.within_budget else 'no'}**."), ""]
    if d.verdict.startswith("KEEP OFF (inconclusive"):
        md += [f"The data cannot show an effect smaller than the minimum detectable effect ({d.overall.comparisons[0].mde:.3f} "
               "on all queries); the simpler configuration is kept, as the plan's fallback says.", ""]
    md += ["## Setup", ""] + [f"- {k}: {v}" for k, v in setup.items()] + [""]
    if d.notes:
        md += ["## Notes", ""] + [f"- {n}" for n in d.notes] + [""]
    md += ["## Review", "", "- Reviewer: _(to be signed)_", "- Date: _(to be signed)_", ""]
    return "\n".join(md)


def qualifies(s: dict[str, Any], best_hosted: dict[str, Any] | None, per_query: dict[str, dict[str, float]]) -> tuple[bool, list[str]]:
    why = []
    ok = True
    if not s.get("open_weights"):
        return False, ["hosted only"]
    if s.get("licence") not in COMMERCIAL:
        ok = False
        why.append(f"licence {s.get('licence')} does not allow commercial use")
    if s.get("max_input_tokens", 0) < 512:
        ok = False
        why.append("input limit under 512 tokens")
    v = {x["variant"]: x for x in s.get("variants", [])}
    loss = v["f32"]["ndcg10"] - v.get("int8+rescore", v["f32"])["ndcg10"]
    if loss > 0.01:
        ok = False
        why.append(f"int8 loses {loss:.3f} nDCG@10")
    if best_hosted:
        c = paired(per_query[best_hosted["model"]], per_query[s["model"]], seed=0)
        gap = v["f32"]["ndcg10"] - next(x for x in best_hosted["variants"] if x["variant"] == "f32")["ndcg10"]
        if c.diff.high < 0 and gap < -0.05:
            ok = False
            why.append(f"nDCG@10 {gap:+.3f} against {best_hosted['model']}, significantly below")
        else:
            why.append(f"nDCG@10 {gap:+.3f} against {best_hosted['model']} "
                       f"(paired difference {c.diff.mean:+.3f} [{c.diff.low:+.3f}, {c.diff.high:+.3f}])")
    return ok, why


def bakeoff_md(dir_: Path) -> tuple[str, list[str]]:
    sums = [json.loads(p.read_text()) for p in sorted(dir_.glob("*.json"))]
    if not sums:
        return "# Embedding model bake-off\n\nNo runs.\n", []
    per_query = {s["model"]: {r["query"]: r["ndcg10"] for r in rows(dir_ / (Path(s["model"].replace("/", "_").replace(":", "_")).name + ".perquery.jsonl"))} for s in sums}
    f32 = lambda s: next(v for v in s["variants"] if v["variant"] == "f32")  # noqa: E731
    hosted = [s for s in sums if not s.get("open_weights")]
    best_hosted = max(hosted, key=lambda s: f32(s)["ndcg10"]) if hosted else None
    set_name = sums[0]["set"]
    md = [f"# Embedding model bake-off (RET-036)", "",
          f"Set: **{set_name}** ({sums[0]['documents']:,} documents, {sums[0]['queries']} judged queries), "
          f"through OpenRouter at prices of {sums[0]['priced_on']}. Quality is nDCG@10 with a bootstrap interval; "
          "latency is one query embedded per request, from this machine.", "",
          "| Model | Weights | Licence | nDCG@10 | MRR@10 | Recall@100 | Query p50 / p95 ms | $ per M tokens | "
          "Dimensions | Max input | Index MB (f32) |", "|---|---|---|---|---|---|---|---|---|---|---|"]
    from .stats import bootstrap_mean
    for s in sorted(sums, key=lambda s: -f32(s)["ndcg10"]):
        est = bootstrap_mean(per_query[s["model"]].values())
        md.append("| {} | {} | {} | {:.3f} [{:.3f}, {:.3f}] | {:.3f} | {:.3f} | {:.0f} / {:.0f} | {} | {} | {:,} | {:.1f} |".format(
            s["model"], "open" if s["open_weights"] else "hosted", s["licence"], est.mean, est.low, est.high,
            f32(s)["mrr10"], f32(s)["recall100"], s["query_latency_ms"]["p50"], s["query_latency_ms"]["p95"],
            f"${s['usd_per_mtok']}", s["dimensions"], s["max_input_tokens"], f32(s)["index_mb"]))
    md += ["", "## Index size and quality at each precision", "",
           "| Model | Precision | nDCG@10 | Loss against f32 | Scan bytes per vector | Index MB |", "|---|---|---|---|---|---|"]
    for s in sums:
        base = f32(s)["ndcg10"]
        for v in s["variants"]:
            md.append(f"| {s['model']} | {v['variant']} | {v['ndcg10']:.3f} | {base - v['ndcg10']:+.3f} | "
                      f"{v['scan_bytes_per_vector']:,} | {v['index_mb']:.1f} |")
    md += ["", "Reduced dimensions keep the first components; only models trained for it (Matryoshka) are meant to "
           "be truncated, so the loss for the others is expected.", "",
           "## Self-hosted qualification (exit criterion)", "",
           "| Model | Qualifies | Why |", "|---|---|---|"]
    qualified = []
    for s in sums:
        if not s.get("open_weights"):
            continue
        ok, why = qualifies(s, best_hosted, per_query)
        if ok:
            qualified.append(s["model"])
        md.append(f"| {s['model']} | {'yes' if ok else 'no'} | {'; '.join(why)} |")
    md += ["", "Every paid call, with its tokens and dollars, is in the spend ledger (`spend.jsonl`).", "",
           "Quality was measured with each model served by OpenRouter's providers. Qualification for air-gapped "
           "use means the same weights, bundled (`cerag models bundle`) and served by the self-hosted adapter; "
           "running them on CERAG's own server is still to be done.", ""]
    return "\n".join(md), qualified


def _dominates(c2: float, s2: float, c: float, s: float) -> bool:
    """Whether (cost c2, quality s2) dominates (c, s). Differences under 0.005 in quality or 5% in cost
    are ties: reranking the same candidates costs a little more or less with their lengths."""
    cheaper = c2 < c * 0.95 - 1e-12
    better = s2 > s + 0.005
    return c2 <= c * 1.05 + 1e-12 and s2 >= s - 0.005 and (cheaper or better)


def frontier_md(runs: dict[str, list[dict[str, Any]]], index_usd: float) -> tuple[str, str]:
    pts = []
    for name, rs in sorted(runs.items()):
        if rs:
            pts.append((name, fmean(r.get("usd", 0.0) for r in rs) * 1000, fmean(r["rr10"] for r in rs)))
    md = ["# Cost-quality frontier (RET-067)", "",
          "Quality is MRR@10 over the repository-level set; cost is model spend per 1,000 queries. Indexing is a "
          f"one-time cost: ${index_usd:.4f} for the whole repository with the embedding model. Differences under "
          "0.005 MRR or 5% in cost are ties.", "",
          "| Profile | MRR@10 | $ per 1,000 queries | On the frontier |", "|---|---|---|---|"]
    by_class: dict[str, dict[str, list[dict[str, Any]]]] = defaultdict(lambda: defaultdict(list))
    for name, rs in runs.items():
        for r in rs:
            by_class[r.get("class") or "?"][name].append(r)
    for name, cost, q in pts:
        dom = any(_dominates(c, s, cost, q) for n, c, s in pts if n != name)
        md.append(f"| {name} | {q:.3f} | ${cost:.4f} | {'no' if dom else 'yes'} |")
    md += ["", "By task class (a profile enters production only if it is on the frontier for at least one class):", "",
           "| Class | Profile | Queries | MRR@10 | $ per 1,000 queries | On the frontier |", "|---|---|---|---|---|---|"]
    for cls, by in sorted(by_class.items()):
        cpts = [(n, fmean(r.get("usd", 0.0) for r in rs) * 1000, fmean(r["rr10"] for r in rs), len(rs)) for n, rs in sorted(by.items())]
        for n, c, q, k in cpts:
            dom = any(_dominates(c2, s2, c, q) for n2, c2, s2, _ in cpts if n2 != n)
            md.append(f"| {cls} | {n} | {k} | {q:.3f} | ${c:.4f} | {'no' if dom else 'yes'} |")
    svg = cost_quality_svg([(n, c, q) for n, c, q in pts])
    svg = svg.replace("mean cost per task (USD)", "USD per 1,000 queries").replace(">success<", ">MRR@10<")
    return "\n".join(md) + "\n\n![Cost against MRR@10](frontier.svg)\n", svg


def record_spend(spend: Path, ledger_path: Path | None = None, step: str = "bp31") -> float:
    """Adds BP-31's spend, from the gateway's ledger, to the development ledger (the $20 cap), once."""
    from .ledger import Ledger
    total = sum(json.loads(l)["usd"] for l in spend.read_text().splitlines() if l.strip()) if spend.exists() else 0.0
    led = Ledger(ledger_path)
    already = led.spent_in(step)
    if total - already > 1e-9:
        led.add(round(total - already, 6), step=step, source=str(spend), note="OpenRouter embeddings and reranking")
    return total


def run(ablation: Path, bakeoff: Path, out: Path, spend: Path | None = None, ledger: Path | None = None,
        tolerance: float = 0.02, min_queries: int = 20, cost_budget: float = 0.001,
        latency_waiver: str | None = None) -> dict[str, str]:
    out.mkdir(parents=True, exist_ok=True)
    verdicts: dict[str, str] = {}
    md, qualified = bakeoff_md(bakeoff)
    (out / "bakeoff.md").write_text(md)
    verdicts["qualified"] = ", ".join(qualified) or "none"
    runs = {p.name.split(".")[0]: rows(p) for p in sorted(ablation.glob("B*.perquery.jsonl"))}
    sums = {p.stem: json.loads(p.read_text()) for p in sorted(ablation.glob("B*.json"))}
    any_sum = next(iter(sums.values()), {})
    setup = {
        "Repository": f"{any_sum.get('repo', '?')} (public crates with the queried doc comments removed)",
        "Queries": any_sum.get("queries", "?"),
        "Embedding model": any_sum.get("embedding_model", "?"),
        "Reranker": next((s["reranker"] for s in sums.values() if s.get("reranker")), "?"),
        "Rows": f"`{ablation}`",
    }
    for layer, base, what in LAYERS:
        d = decide(runs, layer, base, what, tolerance=tolerance, min_queries=min_queries, cost_budget=cost_budget,
                   latency_waiver=latency_waiver)
        if d is None:
            continue
        (out / f"{layer}.md").write_text(decision_md(d, setup))
        verdicts[layer] = d.verdict
    if runs:
        fm, svg = frontier_md(runs, any_sum.get("index_usd", 0.0))
        (out / "frontier.md").write_text(fm)
        (out / "frontier.svg").write_text(svg)
    if spend is not None:
        verdicts["spent_usd"] = f"{record_spend(spend, ledger):.4f}"
    return verdicts
