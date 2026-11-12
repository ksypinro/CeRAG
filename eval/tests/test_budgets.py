import re
import unittest
from pathlib import Path

from cerag_eval.profiles import BUDGETS

CONTRACT = Path(__file__).resolve().parents[2] / "docs" / "contract.md"


class BudgetTableTests(unittest.TestCase):
    def test_harness_budgets_match_the_contract(self):
        rows = {}
        for line in CONTRACT.read_text().splitlines():
            m = re.match(r"\| (T\d) \| [^|]+ \| (\d+) / (\d+) \|", line)
            if m:
                cells = [c.strip() for c in line.strip("|").split("|")]
                wall = cells[4]
                secs = int(re.match(r"(\d+)", wall).group(1)) * (60 if "min" in wall else 1)
                rows[m.group(1)] = (int(m.group(2)), int(m.group(3)), secs)
        self.assertEqual(set(rows), set(BUDGETS))
        for cls, (d, mx, wall) in rows.items():
            self.assertEqual((BUDGETS[cls][0], BUDGETS[cls][1], BUDGETS[cls][4]), (d, mx, wall), cls)


if __name__ == "__main__":
    unittest.main()
