import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.adapters import ShellHarnessAdapter
from cerag_eval.horizon import report_horizons
from cerag_eval.model import ScriptedClient
from cerag_eval.report import write_report
from cerag_eval.runner import RunSpec, run
from cerag_eval.tasks import TaskRecord
from cerag_eval.tasks import read_jsonl

from helpers import make_repo, t1_task


def tool(i, name, **inp):
    return {"type": "tool_use", "id": f"t{i}", "name": name, "input": inp}


class EndToEndTests(unittest.TestCase):
    def test_b0_and_b0_lc_runs_are_graded_traced_and_reported(self):
        repo, base, _ = make_repo()
        task = TaskRecord.from_dict({**t1_task(repo, base), "human_minutes": 3})
        client = ScriptedClient([
            # B0: search, read, answer
            [tool(1, "search", pattern="def divide")],
            [tool(2, "read_file", path="calc.py")],
            '{"locations": ["calc.py:8-10"]}',
            # B0-LC: a wrong answer
            '{"locations": ["README.md:1-3"]}',
        ])
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / "run"
            results = run(RunSpec(tasks=[task], profiles=["B0", "B0-LC"],
                                  adapters={"shell": ShellHarnessAdapter(client)}, seeds=1, out_dir=out,
                                  cache=Path(d) / "cache"))
            rows = list(read_jsonl(results))
            by_profile = {r["profile"]: r for r in rows}
            self.assertEqual(by_profile["B0"]["score"], 1.0)
            self.assertEqual(by_profile["B0"]["tool_calls"], 2)
            self.assertEqual(by_profile["B0"]["context"]["explored_recall"], 1.0)
            self.assertEqual(by_profile["B0-LC"]["score"], 0.0)
            self.assertEqual(by_profile["B0"]["shortcut_flags"], [])
            spans = json.loads(Path(by_profile["B0"]["trace"]).read_text())["spans"]
            self.assertEqual([s["name"] for s in spans], ["invoke_agent", "execute_tool", "execute_tool"])
            report = write_report(rows, out).read_text()
            self.assertIn("| B0-LC · shell | B0 · shell | 1 |", report)
            horizons = report_horizons(rows, {})
            self.assertEqual([h["tasks"] for h in horizons], [1, 1])
            self.assertTrue(all(h["reason"] == "too few tasks for a meaningful interval" for h in horizons))


if __name__ == "__main__":
    unittest.main()
