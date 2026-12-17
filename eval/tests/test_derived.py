"""The BP-53 gate for generated knowledge, on synthetic rows: no model is called."""

import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval import derived
from cerag_eval.ledger import Ledger
from test_layers import ablation_rows, write_rows


class DerivedGate(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.abl = self.tmp / "ablation"
        n = 100
        write_rows(self.abl, "B2", ablation_rows("B2", n, 0.0, 1, 0.0, 50))
        write_rows(self.abl, "B2D", ablation_rows("B2D", n, 0.12, 1, 0.0, 55))   # better
        write_rows(self.abl, "B2S", ablation_rows("B2S", n, -0.10, 1, 0.0, 55))  # worse
        self.gen = self.tmp / "full.json"
        self.gen.write_text(json.dumps({"model": "m", "chunks": 120, "valid": 140,
                                        "levels": {"chunk": 100, "file": 30, "module": 9, "repository": 1},
                                        "stats": {"refused": {"a sentence may not copy the code it cites": 3},
                                                  "failed": 0}}))
        self.spend = self.tmp / "spend.jsonl"
        # Two records on one line, as concurrent writers left them before the fix.
        rec = {"at": 1, "provider": "openrouter", "model": "m", "purpose": "generation", "tokens": 10, "usd": 0.25}
        self.spend.write_text(json.dumps(rec) + json.dumps(rec) + "\n" + json.dumps(rec) + "\n")

    def test_layers_are_decided_against_b2_with_the_generation_recorded(self):
        ledger = self.tmp / "ledger.json"
        v = derived.run(self.abl, self.tmp / "out", self.gen, self.spend, ledger)
        self.assertEqual(v["B2D"], "ENABLE")
        self.assertEqual(v["B2S"], "REJECT")
        self.assertNotIn("B2DS", v, "no rows, no decision")
        md = (self.tmp / "out" / "B2D.md").read_text()
        self.assertIn("deterministic chunk header", md)
        self.assertIn("upper bound for private code", md)
        self.assertIn("$0.7500", md)
        self.assertIn("3: a sentence may not copy the code it cites", md)
        self.assertIn("100 descriptions of 120 code chunks", md)
        self.assertIn("Reviewer", md)
        # Spend goes into the development ledger once.
        self.assertAlmostEqual(Ledger(ledger).spent_in("bp53"), 0.75)
        derived.run(self.abl, self.tmp / "out", self.gen, self.spend, ledger)
        self.assertAlmostEqual(Ledger(ledger).spent_in("bp53"), 0.75)

    def test_a_ledger_is_normalised_one_record_per_line(self):
        self.assertEqual(derived.normalise_ledger(self.spend), 3)
        lines = self.spend.read_text().splitlines()
        self.assertEqual(len(lines), 3)
        self.assertTrue(all(json.loads(l)["usd"] == 0.25 for l in lines))


if __name__ == "__main__":
    unittest.main()
