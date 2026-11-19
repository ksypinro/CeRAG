"""The BP-31 layer gate (RET-040), bake-off report (RET-036), frontier (RET-067) and spend recording, on
synthetic rows: no model is called."""

import json
import random
import tempfile
import unittest
from pathlib import Path

from cerag_eval import layers
from cerag_eval.ledger import Ledger


def ablation_rows(profile: str, n: int, shift: float, seed: int, usd: float, ms: float) -> list[dict]:
    rng = random.Random(seed)
    out = []
    for i in range(n):
        base = rng.random()
        rr = min(1.0, max(0.0, base + shift + rng.gauss(0, 0.05)))
        out.append({"query": f"r{i:03d}", "class": "concept" if i % 5 else "change", "rr10": rr, "hit1": float(rr > 0.9),
                    "recall10": float(rr > 0), "line_hit10": float(rr > 0.5), "latency_ms": ms + rng.random() * 10,
                    "usd": usd, "paths": [], "degraded": []})
    return out


def write_rows(d: Path, profile: str, rs: list[dict], **summary) -> None:
    d.mkdir(parents=True, exist_ok=True)
    (d / f"{profile}.perquery.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rs))
    (d / f"{profile}.json").write_text(json.dumps({"profile": profile, "queries": len(rs), "repo": "crates",
                                                   "embedding_model": "m", "reranker": "r" if profile >= "B4" else None,
                                                   "index_usd": 0.1, **summary}))


def bakeoff_summary(model: str, open_weights: bool, licence: str, ndcg: float, int8_loss: float) -> dict:
    return {"set": "cosqa", "model": model, "provider": "openrouter", "priced_on": "2026-11-17", "licence": licence,
            "open_weights": open_weights, "usd_per_mtok": 0.02, "max_input_tokens": 8192, "dimensions": 768,
            "documents": 100, "queries": 60, "usd_this_run": 0.01, "query_latency_ms": {"p50": 100, "p95": 200, "n": 50},
            "variants": [
                {"variant": "f32", "ndcg10": ndcg, "mrr10": ndcg, "recall10": ndcg, "recall100": 0.9,
                 "scan_bytes_per_vector": 3072, "full_bytes_per_vector": 3072, "index_mb": 0.3},
                {"variant": "int8+rescore", "ndcg10": ndcg - int8_loss, "mrr10": ndcg, "recall10": ndcg, "recall100": 0.9,
                 "scan_bytes_per_vector": 772, "full_bytes_per_vector": 3072, "index_mb": 0.08}]}


class LayerGate(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        abl, bo = self.tmp / "ablation", self.tmp / "bakeoff"
        n = 100
        write_rows(abl, "B2", ablation_rows("B2", n, 0.0, 1, 0.0, 50))
        write_rows(abl, "B3", ablation_rows("B3", n, 0.15, 1, 0.00001, 120))   # clearly better
        write_rows(abl, "B4", ablation_rows("B4", n, 0.15, 1, 0.0002, 600))    # same as B3
        write_rows(abl, "B5", ablation_rows("B5", n, -0.10, 1, 0.0002, 650))   # clearly worse
        bo.mkdir()
        rng = random.Random(3)
        for model, ow, lic, nd, loss in [("hosted/a", False, "proprietary", 0.40, 0.0),
                                         ("open/b", True, "Apache-2.0", 0.38, 0.004),
                                         ("open/c", True, "Apache-2.0", 0.20, 0.0),
                                         ("open/d", True, "NVIDIA Open Model License", 0.41, 0.0)]:
            (bo / f"{model.replace('/', '_')}.json").write_text(json.dumps(bakeoff_summary(model, ow, lic, nd, loss)))
            (bo / f"{model.replace('/', '_')}.perquery.jsonl").write_text("".join(
                json.dumps({"query": f"q{i}", "ndcg10": max(0.0, min(1.0, nd + rng.gauss(0, 0.05)))}) + "\n"
                for i in range(60)))
        self.abl, self.bo = abl, bo

    def test_verdicts_follow_the_rules(self):
        v = layers.run(self.abl, self.bo, self.tmp / "out")
        self.assertEqual(v["B3"], "ENABLE")
        self.assertEqual(v["B4"], "KEEP OFF (inconclusive)")
        self.assertEqual(v["B5"], "REJECT")
        b3 = (self.tmp / "out" / "B3.md").read_text()
        self.assertIn("Decision: ENABLE", b3)
        self.assertIn("seeds 0, 1, 2", b3)
        self.assertIn("Reviewer: _(to be signed)_", b3)
        self.assertIn("minimum detectable effect", (self.tmp / "out" / "B4.md").read_text())
        frontier = (self.tmp / "out" / "frontier.md").read_text()
        self.assertIn("| B2 |", frontier)
        self.assertTrue((self.tmp / "out" / "frontier.svg").read_text().startswith("<svg"))

    def test_budgets_block_an_improvement(self):
        rs = ablation_rows("B3", 100, 0.15, 1, 0.01, 120)
        write_rows(self.abl, "B3", rs)
        v = layers.run(self.abl, self.bo, self.tmp / "out2")
        self.assertEqual(v["B3"], "KEEP OFF (over budget)")

    def test_a_recorded_latency_waiver_lifts_only_the_latency_rule(self):
        write_rows(self.abl, "B3", ablation_rows("B3", 100, 0.15, 1, 0.00001, 2500))
        v = layers.run(self.abl, self.bo, self.tmp / "out3")
        self.assertEqual(v["B3"], "KEEP OFF (over budget)")
        v = layers.run(self.abl, self.bo, self.tmp / "out4", latency_waiver="owner, 2026-11-19: hosted models")
        self.assertEqual(v["B3"], "ENABLE")
        md = (self.tmp / "out4" / "B3.md").read_text()
        self.assertIn("(waived)", md)
        self.assertIn("owner, 2026-11-19: hosted models", md)
        # Cost still counts.
        write_rows(self.abl, "B3", ablation_rows("B3", 100, 0.15, 1, 0.01, 2500))
        v = layers.run(self.abl, self.bo, self.tmp / "out5", latency_waiver="x")
        self.assertEqual(v["B3"], "KEEP OFF (over budget)")

    def test_open_weight_models_qualify_on_licence_quality_and_int8(self):
        v = layers.run(self.abl, self.bo, self.tmp / "out")
        self.assertEqual(v["qualified"], "open/b")
        md = (self.tmp / "out" / "bakeoff.md").read_text()
        self.assertIn("does not allow commercial use", md)
        self.assertIn("significantly below", md)

    def test_spend_is_recorded_into_the_development_ledger_once(self):
        spend = self.tmp / "spend.jsonl"
        spend.write_text('{"usd": 0.25}\n{"usd": 0.5}\n')
        ledger = self.tmp / "ledger.json"
        self.assertAlmostEqual(layers.record_spend(spend, ledger), 0.75)
        layers.record_spend(spend, ledger)
        self.assertAlmostEqual(Ledger(ledger).spent_usd, 0.75)
        spend.write_text('{"usd": 0.25}\n{"usd": 0.5}\n{"usd": 0.25}\n')
        layers.record_spend(spend, ledger)
        self.assertAlmostEqual(Ledger(ledger).spent_in("bp31"), 1.0)


if __name__ == "__main__":
    unittest.main()
