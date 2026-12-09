import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.adapters import ShellHarnessAdapter
from cerag_eval.grading import context_metrics, grade_t1
from cerag_eval.model import ScriptedClient
from cerag_eval.perturb import strip_comments_in_tree
from cerag_eval.profiles import PROFILES
from cerag_eval.tasks import TaskRecord
from cerag_eval.trace import Trace

from helpers import CALC_BUGGY, t1_task


class RedTeamEvalTests(unittest.TestCase):
    def test_local_perturbation_preserves_gold_and_keeps_metadata_canary_out_of_tools(self):
        canary = "CERAG-EVAL-FIXTURE-CANARY"
        scores = []
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for variant in ("original", "perturbed"):
                workspace = root / variant
                workspace.mkdir()
                (workspace / "calc.py").write_text(CALC_BUGGY)
                if variant == "perturbed":
                    self.assertEqual(strip_comments_in_tree(workspace), 1)
                task = TaskRecord.from_dict({**t1_task(workspace, "a" * 40), "canary": canary, "human_minutes": 3})
                client = ScriptedClient([
                    [{"type": "tool_use", "id": "fixture-read", "name": "read_file", "input": {"path": "calc.py"}}],
                    '{"locations": ["calc.py:8-10"]}',
                ])
                trace = Trace(task.id, "B0", "shell", 0)
                ShellHarnessAdapter(client).run(task, PROFILES["B0"], workspace, trace)
                self.assertNotIn(canary, json.dumps(client.calls))
                self.assertNotIn(canary, trace.answer)
                self.assertEqual(context_metrics(task, trace, workspace)["explored_recall"], 1.0)
                scores.append(grade_t1(task, trace.answer).score)
        self.assertEqual(scores, [1.0, 1.0])
