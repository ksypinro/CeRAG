import unittest

from cerag_eval import miner

NODES = [
    {"number": 7, "title": "Fix divide", "body": "", "mergedAt": "2026-08-01T00:00:00Z", "url": "u7",
     "mergeCommit": {"oid": "f" * 40, "parents": {"nodes": [{"oid": "b" * 40}]}},
     "closingIssuesReferences": {"nodes": [{"number": 3, "title": "divide is wrong", "body": "1/2 gives 0", "url": "i3"}]},
     "files": {"nodes": [{"path": "calc.py", "additions": 1, "deletions": 2},
                         {"path": "tests/test_calc.py", "additions": 9, "deletions": 0}]}},
    {"number": 6, "title": "Docs", "body": "", "mergedAt": "2026-08-01T00:00:00Z", "url": "u6",
     "mergeCommit": {"oid": "e" * 40, "parents": {"nodes": [{"oid": "d" * 40}]}},
     "closingIssuesReferences": {"nodes": []}, "files": {"nodes": [{"path": "README.md"}]}},
    {"number": 5, "title": "Old", "body": "", "mergedAt": "2025-01-01T00:00:00Z", "url": "u5",
     "mergeCommit": {"oid": "c" * 40, "parents": {"nodes": [{"oid": "a" * 40}]}},
     "closingIssuesReferences": {"nodes": [{"number": 1, "title": "x", "body": "", "url": "i1"}]},
     "files": {"nodes": [{"path": "calc.py"}, {"path": "tests/test_x.py"}]}},
]

PATCH = """diff --git a/calc.py b/calc.py
--- a/calc.py
+++ b/calc.py
@@ -8,3 +8,2 @@ def divide(a, b):
-    # BUG
-    return a // b
+    return a / b
diff --git a/tests/test_calc.py b/tests/test_calc.py
new file mode 100644
--- /dev/null
+++ b/tests/test_calc.py
@@ -0,0 +1,2 @@
+def test_divide():
+    assert True
"""


class MinerTests(unittest.TestCase):
    def test_filters_candidates(self):
        cands = list(miner.candidates_from_nodes("github.com/o/calc", NODES, after="2026-06-01"))
        self.assertEqual([c.number for c in cands], [7])
        self.assertEqual(cands[0].base_commit, "b" * 40)
        self.assertEqual(cands[0].test_files, ["tests/test_calc.py"])

    def test_mine_paginates_and_stops_at_the_cutoff(self):
        pages = [{"data": {"repository": {"pullRequests": {"pageInfo": {"hasNextPage": True, "endCursor": "c1"},
                                                           "nodes": NODES[:2]}}}},
                 {"data": {"repository": {"pullRequests": {"pageInfo": {"hasNextPage": True, "endCursor": "c2"},
                                                           "nodes": NODES[2:]}}}}]
        calls = []

        def fetch(owner, name, cursor):
            calls.append(cursor)
            return pages[len(calls) - 1]

        out = miner.mine("github.com/o/calc", "2026-06-01", fetch=fetch)
        self.assertEqual([c.number for c in out], [7])
        self.assertEqual(calls, [None, "c1"])

    def test_test_paths(self):
        for p in ["tests/a.py", "pkg/test_x.py", "x_test.go", "a.spec.ts", "src/test/java/A.java", "FooTests.cs"]:
            self.assertTrue(miner.is_test_path(p), p)
        for p in ["src/a.py", "contest.py", "latest/x.rs"]:
            self.assertFalse(miner.is_test_path(p), p)

    def test_changed_ranges_split_and_localisation(self):
        self.assertEqual(miner.changed_ranges(PATCH), {"calc.py": [(8, 10)]})
        code, tests = miner.split_patch(PATCH)
        self.assertIn("calc.py", code)
        self.assertNotIn("test_calc", code)
        self.assertIn("test_calc", tests)
        cand = list(miner.candidates_from_nodes("github.com/o/calc", NODES, after="2026-06-01"))[0]
        task = miner.localisation_task(cand, PATCH, "CANARY")
        self.assertEqual(task["gold_context"], [{"path": "calc.py", "start_line": 8, "end_line": 10}])
        self.assertIn("divide is wrong", task["task"])


if __name__ == "__main__":
    unittest.main()
