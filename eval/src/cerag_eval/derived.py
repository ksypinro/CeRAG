"""BP-53: the ablation gate (RET-040) for evidence-linked generated knowledge.

Generated chunk descriptions (ING-094) and generated file summaries (ING-093) are extra lexical fields
fused into `search` on Concept and Change routes. Each is decided against B2 (lexical with the
deterministic chunk header, RET-032) on the same paired per-query rows as BP-31, under the same rules:
an improvement in a task class with enough queries under all three bootstrap seeds, no regression beyond
the tolerance, and latency and query cost within budget. Generation is a one-time, per-blob cost; it is
reported with the decision, not charged per query.

No model is called here: this reads `cerag eval ablate` rows and the generator's report.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

from . import layers

LAYERS = (
    ("B2D", "B2", "generated chunk descriptions (ING-094)"),
    ("B2S", "B2", "generated file summaries (ING-093)"),
    ("B2DS", "B2", "generated descriptions and file summaries"),
)

# A lexical field over a few hundred thousand tokens: the B3 budget for an added lexical-speed layer.
LATENCY_BUDGET_MS = 500.0

MEMORISATION = (
    "The corpus is popular public crates, and the queries are their own doc comments (removed from the "
    "indexed copy). A model that has seen these crates may write descriptions close to the removed "
    "comments, so the measured gain is an upper bound for private code, which no model has seen. A "
    "private-repository ablation is needed before the layer is enabled beyond public code."
)


def ledger_records(path: Path) -> list[dict[str, Any]]:
    """Every record in a gateway spend ledger, tolerating lines that hold more than one record (written
    by concurrent callers before the BP-53 fix)."""
    if not path.exists():
        return []
    text, dec, i, out = path.read_text(), json.JSONDecoder(), 0, []
    while i < len(text):
        while i < len(text) and text[i].isspace():
            i += 1
        if i >= len(text):
            break
        rec, i = dec.raw_decode(text, i)
        out.append(rec)
    return out


def normalise_ledger(path: Path) -> int:
    """Rewrite a gateway spend ledger one record per line, values unchanged. Returns the record count."""
    recs = ledger_records(path)
    path.write_text("".join(json.dumps(r, separators=(",", ":")) + "\n" for r in recs))
    return len(recs)


def record_spend(spend: Path, ledger_path: Path | None = None, step: str = "bp53") -> float:
    """Add BP-53's generation spend to the development ledger (the $20 cap), once."""
    from .ledger import Ledger

    total = sum(r["usd"] for r in ledger_records(spend))
    led = Ledger(ledger_path)
    already = led.spent_in(step)
    if total - already > 1e-9:
        led.add(round(total - already, 6), step=step, source=str(spend),
                note="OpenRouter chat: generated descriptions and summaries of the public eval corpus")
    return total


def run(ablation: Path, out: Path, generation: Path | None = None, spend: Path | None = None,
        ledger: Path | None = None, tolerance: float = 0.02, min_queries: int = 20,
        cost_budget: float = 0.001) -> dict[str, str]:
    out.mkdir(parents=True, exist_ok=True)
    runs = {p.name.split(".")[0]: layers.rows(p) for p in sorted(ablation.glob("B*.perquery.jsonl"))}
    sums = {p.stem: json.loads(p.read_text()) for p in sorted(ablation.glob("B*.json"))}
    gen = json.loads(generation.read_text()) if generation and generation.exists() else {}
    spent = sum(r["usd"] for r in ledger_records(spend)) if spend else None
    any_sum = next(iter(sums.values()), {})
    setup: dict[str, Any] = {
        "Repository": f"{any_sum.get('repo', '?')} (public crates with the queried doc comments removed)",
        "Queries": any_sum.get("queries", "?"),
        "Base": "B2: lexical retrieval with the deterministic chunk header (RET-032), no model at query time",
        "Rows": f"`{ablation}`",
    }
    if gen:
        levels = gen.get("levels", {})
        passes = gen.get("passes") or [{"calls": gen.get("stats", {}).get("calls", 0),
                                        "refused": gen.get("stats", {}).get("refused", {}),
                                        "failed": gen.get("stats", {}).get("failed", 0)}]
        refused: dict[str, int] = {}
        for p in passes:
            for k, v in p.get("refused", {}).items():
                refused[k] = refused.get(k, 0) + v
        setup["Generation model"] = gen.get("model", "?")
        setup["Generated layer"] = (f"{gen.get('valid', '?')} valid artefacts: {levels.get('chunk', 0)} descriptions of "
                                    f"{gen.get('chunks', '?')} code chunks, {levels.get('file', 0)} file, "
                                    f"{levels.get('module', 0)} directory and {levels.get('repository', 0)} repository summaries")
        setup["Model calls"] = f"{sum(p.get('calls', 0) for p in passes)} in {len(passes)} pass(es)"
        setup["Refused by the checks, all passes"] = (
            f"{sum(refused.values())} ({'; '.join(f'{v}: {k}' for k, v in sorted(refused.items())) or 'none'}); "
            "a refused chunk was asked again in the next pass")
        setup["Malformed replies, all passes"] = sum(p.get("failed", 0) for p in passes)
    if spent is not None:
        setup["Generation spend (one-time, BP-53 ledger)"] = f"${spent:.4f}"
    verdicts: dict[str, str] = {}
    for layer, base, what in LAYERS:
        d = layers.decide(runs, layer, base, what, tolerance=tolerance, min_queries=min_queries,
                          cost_budget=cost_budget, latency_budget={layer: LATENCY_BUDGET_MS})
        if d is None:
            continue
        d.notes.append(MEMORISATION)
        d.notes.append("Generation is one-time per blob and model: unchanged code reuses its artefacts by key; "
                       "an artefact stops counting as soon as any file it cites changes (INC-096). Query-time "
                       "cost is zero: the fields are local BM25 indexes.")
        d.notes.append("Results never carry generated text: a field only ranks code, and a hit counts only "
                       "while its file still has the cited blob.")
        (out / f"{layer}.md").write_text(layers.decision_md(d, setup))
        verdicts[layer] = d.verdict
    if spend is not None:
        verdicts["spent_usd"] = f"{record_spend(spend, ledger):.4f}"
    return verdicts
