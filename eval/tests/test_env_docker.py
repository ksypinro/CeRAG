"""Container path for T6 tasks. Needs Docker and network for the image build; opt in with
CERAG_EVAL_DOCKER=1."""

import os
import tempfile
import unittest
from pathlib import Path

from cerag_eval import env as envmod
from cerag_eval import miner
from cerag_eval.grading import grade_t6
from cerag_eval.tasks import Environment, TaskRecord
from cerag_eval.workspace import apply_patch, diff, mirror, snapshot

from helpers import make_repo

ENV = Environment(image="python:3.12-slim", install="pip install -q pytest",
                  test="python -m pytest -q -p no:cacheprovider --junitxml=/tmp/junit.xml {tests}")


@unittest.skipUnless(os.environ.get("CERAG_EVAL_DOCKER") == "1", "set CERAG_EVAL_DOCKER=1 to run")
class DockerEnvTests(unittest.TestCase):
    def test_validate_and_grade_a_t6_task(self):
        repo, base, fix = make_repo()
        work = Path(tempfile.mkdtemp())
        m = mirror(str(repo), work / "cache")
        code_patch, test_patch = miner.split_patch(diff(m, base, fix))
        base_ws = snapshot(m, base, work / "base")
        apply_patch(base_ws, test_patch)
        fixed_ws = snapshot(m, base, work / "fixed")
        apply_patch(fixed_ws, test_patch + code_patch)
        tag = envmod.build_image(ENV, base_ws)
        before = envmod.run_tests(tag, ENV, base_ws)
        after = envmod.run_tests(tag, ENV, fixed_ws)
        f2p, p2p = envmod.split_tests(before, after)
        self.assertEqual(f2p, ["tests.test_calc::test_divide"])
        self.assertIn("tests.test_add::test_add", p2p)
        task = TaskRecord.from_dict({"id": "t6-calc", "class": "T6", "repo": str(repo), "base_commit": base,
                                     "task": "fix divide", "tests": {"fail_to_pass": f2p, "pass_to_pass": p2p},
                                     "environment": ENV.__dict__})
        self.assertEqual(grade_t6(task, after.passed, after.failed).score, 1.0)
        self.assertEqual(grade_t6(task, before.passed, before.failed).score, 0.0)


if __name__ == "__main__":
    unittest.main()
