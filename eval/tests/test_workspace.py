import tempfile
import unittest
from pathlib import Path

from cerag_eval.workspace import git, mirror, snapshot, workspace_diff

from helpers import make_repo


class WorkspaceTests(unittest.TestCase):
    def test_snapshot_holds_only_the_base_commit(self):
        repo, base, fix = make_repo()
        with tempfile.TemporaryDirectory() as cache:
            m = mirror(str(repo), Path(cache))
            ws = snapshot(m, base, Path(cache) / "ws")
            self.assertIn("a // b", (ws / "calc.py").read_text())
            self.assertFalse((ws / "tests" / "test_calc.py").exists())
            log = git("log", "--oneline", cwd=ws).decode().strip().splitlines()
            self.assertEqual(len(log), 1, "the fix must not be reachable from the workspace")
            with self.assertRaises(Exception):
                git("cat-file", "-e", fix, cwd=ws)
            (ws / "calc.py").write_text("changed\n")
            (ws / "new.py").write_text("x = 1\n")
            d = workspace_diff(ws)
            self.assertIn("+changed", d)
            self.assertIn("new.py", d)


if __name__ == "__main__":
    unittest.main()
