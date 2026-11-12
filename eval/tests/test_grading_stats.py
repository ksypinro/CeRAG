import math
import tempfile
import unittest
from pathlib import Path

from cerag_eval.grading import (context_metrics, detect_shortcuts, final_json, grade_t1, grade_t2, grade_t3,
                                grade_t6)
from cerag_eval.model import ScriptedClient
from cerag_eval.perturb import strip_python_comments
from cerag_eval.report import build_report
from cerag_eval.stats import bootstrap_mean, paired, per_task
from cerag_eval.tasks import TaskRecord
from cerag_eval.trace import Trace

from helpers import t1_task

T1 = TaskRecord.from_dict(t1_task(Path("/r"), "a" * 40))


class GraderTests(unittest.TestCase):
    def test_final_json_takes_the_last_object(self):
        self.assertEqual(final_json('x {"a": 1} y {"b": {"c": 2}}'), {"b": {"c": 2}})
        self.assertIsNone(final_json("no json"))

    def test_t1(self):
        g = grade_t1(T1, 'Answer:\n{"locations": ["src/x.py:1-2", "calc.py:9-9"]}')
        self.assertEqual(g.score, 1.0)
        self.assertTrue(g.details["line_hit_at_k"])
        self.assertEqual(g.details["first_hit_rank"], 2)
        self.assertEqual(grade_t1(T1, '{"locations": ["calc.py:1-3"]}').details["line_hit_at_k"], False)
        self.assertEqual(grade_t1(T1, "I could not find it").score, 0.0)

    def test_t3(self):
        t3 = TaskRecord.from_dict({**t1_task(Path("/r"), "a" * 40), "class": "T3", "gold_affected": ["a.py", "b.py"]})
        g = grade_t3(t3, '{"affected": ["a.py", "c.py"]}')
        self.assertAlmostEqual(g.score, 0.5)

    def test_t2_judge_and_citation_gate(self):
        t2 = TaskRecord.from_dict({**t1_task(Path("/r"), "a" * 40), "class": "T2", "rubric": ["uses //", "returns int"]})
        with tempfile.TemporaryDirectory() as d:
            Path(d, "calc.py").write_text("\n" * 20)
            judge = ScriptedClient(['{"facts": [true, false]}', '{"facts": [true, true]}'])
            self.assertAlmostEqual(grade_t2(t2, "see calc.py:8-10", Path(d), judge).score, 0.5)
            self.assertEqual(grade_t2(t2, "see calc.py:80-90", Path(d), judge).score, 0.0, "invalid citation")
            self.assertTrue(math.isnan(grade_t2(t2, "x", Path(d), None).score))

    def test_t6(self):
        t6 = TaskRecord.from_dict({**t1_task(Path("/r"), "a" * 40), "class": "T6",
                                   "tests": {"fail_to_pass": ["a"], "pass_to_pass": ["b"]},
                                   "environment": {"image": "i", "test": "t"}})
        self.assertEqual(grade_t6(t6, {"a", "b"}, set()).score, 1.0)
        self.assertEqual(grade_t6(t6, {"a"}, {"b"}).score, 0.0)

    def test_context_metrics_and_shortcuts(self):
        with tempfile.TemporaryDirectory() as d:
            ws = Path(d)
            (ws / "calc.py").write_text("x\n")
            (ws / "other.py").write_text("y\n")
            tr = Trace("t", "B0", "x", 0)
            tr.tool("Read", {"file_path": str(ws / "calc.py")}, "...")
            tr.commands += ["cat other.py", "git log -p", "curl http://evil"]
            tr.tool("Read", {"file_path": "/etc/passwd"}, "...")
            tr.answer = '{"locations": ["calc.py:1-1"]}'
            m = context_metrics(T1, tr, ws)
            self.assertEqual(m["explored_recall"], 1.0)
            self.assertEqual(m["explored_precision"], 0.5)
            self.assertEqual(m["cited_precision"], 1.0)
            flags = detect_shortcuts(tr, ws)
            self.assertTrue(any("git history" in f for f in flags))
            self.assertTrue(any("network" in f for f in flags))
            self.assertTrue(any("outside the workspace" in f for f in flags))


class StatsReportTests(unittest.TestCase):
    def test_bootstrap_and_paired(self):
        est = bootstrap_mean([0, 1, 1, 1, 0, 1, 1, 1, 1, 0])
        self.assertAlmostEqual(est.mean, 0.7)
        self.assertLess(est.low, 0.7)
        self.assertGreater(est.high, 0.7)
        a = {f"t{i}": 0.0 for i in range(30)}
        b = {f"t{i}": 1.0 if i % 2 else 0.0 for i in range(30)}
        c = paired(a, b)
        self.assertAlmostEqual(c.diff.mean, 0.5)
        self.assertEqual(c.shared_tasks, 30)
        self.assertGreater(c.mde, 0)
        self.assertEqual(per_task([("x", 1.0), ("x", 0.0), ("y", float("nan"))]), {"x": 0.5})

    def test_report_sections(self):
        rows = []
        for i in range(6):
            for prof, s in (("B0", i % 2), ("B0-LC", 1)):
                rows.append({"task_id": f"t{i}", "class": "T1", "profile": prof, "harness": "shell", "seed": 0,
                             "score": float(s), "context": {"explored_recall": 0.5}, "tool_calls": 3,
                             "input_tokens": 100, "output_tokens": 10, "cost_usd": 0.02 if prof == "B0" else 0.2,
                             "strata": {"language": "python"}, "shortcut_flags": [], "error": None})
        md, svg = build_report(rows)
        self.assertIn("| B0-LC · shell | B0 · shell | 6 |", md)
        self.assertIn("### By language", md)
        self.assertIn("<circle", svg)


class PerturbTests(unittest.TestCase):
    def test_strip_python_comments_keeps_lines_and_strings(self):
        src = 'x = "# not a comment"  # comment\n# whole line\ny = 2\n'
        out = strip_python_comments(src)
        self.assertEqual(out, 'x = "# not a comment"\n\ny = 2\n')


if __name__ == "__main__":
    unittest.main()
