"""The shadow gate (BP-33) on synthetic rows."""

import json
import random
import tempfile
import unittest
from pathlib import Path

from cerag_eval import shadow


def write(d: Path, profile: str, n: int, cerag: float, grep: float, valid: int, checked: int, seed: int = 1):
    d.mkdir(parents=True, exist_ok=True)
    rng = random.Random(seed)
    rows = [{"commit": f"c{i}", "recall_cerag": float(rng.random() < cerag), "recall_grep": float(rng.random() < grep),
             "latency_ms": 40 + rng.random() * 20} for i in range(n)]
    (d / f"{profile}.perquery.jsonl").write_text("".join(json.dumps(r) + "\n" for r in rows))
    (d / f"{profile}.json").write_text(json.dumps({"profile": profile, "prs": n, "recall_cerag": cerag, "recall_grep": grep,
                                                    "citations_valid": valid, "citations_checked": checked}))


class Gate(unittest.TestCase):
    def test_go_needs_every_criterion(self):
        d = Path(tempfile.mkdtemp()) / "repo"
        write(d, "B4", 80, 0.8, 0.6, 100, 100)
        (d / "load.json").write_text(json.dumps({"threads": 4, "queries": 80, "qps": 50, "latency_ms": {"p50": 30, "p95": 90}}))
        md, v = shadow.report([d], ship="B4", parity_passed=True)
        self.assertEqual(v, "GO", md)
        _, v = shadow.report([d], ship="B4", parity_passed=None)
        self.assertEqual(v, "NO-GO", "parity not measured is not a pass")

    def test_an_invalid_citation_or_low_recall_fails(self):
        d = Path(tempfile.mkdtemp()) / "repo"
        write(d, "B4", 80, 0.8, 0.6, 99, 100)
        (d / "load.json").write_text(json.dumps({"threads": 4, "queries": 80, "qps": 50, "latency_ms": {"p50": 30, "p95": 90}}))
        md, v = shadow.report([d], ship="B4", parity_passed=True)
        self.assertEqual(v, "NO-GO")
        self.assertIn("| Citation validity 100% | fail |", md)
        write(d, "B4", 80, 0.3, 0.6, 100, 100)
        md, v = shadow.report([d], ship="B4", parity_passed=True)
        self.assertIn("| Shadow recall of developer-touched files (target proposed here) | fail |", md)


if __name__ == "__main__":
    unittest.main()
