"""Explored versus used (CTX-052) and read-path outcomes (REL-043) on a synthetic bundle."""

import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval import utilisation
from cerag_eval.recorder import Bundle


def tool(b: Bundle, seq: int, name: str, args: dict, response: dict, h: str) -> None:
    (b.dir / "cassette" / "tools").mkdir(parents=True, exist_ok=True)
    (b.dir / "cassette" / "tools" / f"{h}.json").write_text(json.dumps({"tool": name, "args": args, "response": response}))
    with open(b.dir / "cassette" / "index.jsonl", "a") as f:
        f.write(json.dumps({"kind": "tool", "tool": name, "hash": h, "ts_ms": seq, "seq": seq}) + "\n")


def ctx_item(path: str, a: int, z: int, rule: str, category: str) -> dict:
    return {"citation": f"{path}:{a}-{z}@abc1234", "data": {"kind": "context", "rule": rule, "category": category}}


class Utilisation(unittest.TestCase):
    def test_items_are_matched_to_later_citations_opens_and_edits(self):
        b = Bundle(Path(tempfile.mkdtemp()))
        tool(b, 1, "context_pack", {"task": "x"}, {"tokens": 900, "scope": {"freshness": "fresh"}, "results": [
            ctx_item("src/a.py", 1, 20, "seed", "definition"),
            ctx_item("src/b.py", 5, 9, "callers", "caller"),
            ctx_item("src/c.py", 1, 4, "callers", "caller"),
            ctx_item("tests/t.py", 1, 30, "tests", "test"),
        ]}, "h1")
        tool(b, 2, "open", {"target": "src/b.py:7"}, {"results": []}, "h2")
        tool(b, 3, "search", {"query": "zzz"}, {"tokens": 50, "scope": {"freshness": "stale"}, "results": []}, "h3")
        b.event("harness", "harness_tool_called", tool="edit_file", args={"path": "tests/t.py"})
        b.write_result({"task": "x"}, "The fix is in src/a.py:10-12@abc1234; nothing else.")
        r = utilisation.analyse([b])
        self.assertEqual(r.by_rule["seed"].cited, 1)
        self.assertEqual(r.by_rule["callers"].opened, 1, "b.py opened, c.py not")
        self.assertEqual(r.by_rule["callers"].used, 1)
        self.assertEqual(r.by_rule["tests"].edited, 1)
        self.assertEqual(r.retrieved.used, 3)
        self.assertEqual(r.retrieved.items, 4)
        self.assertEqual((r.responses, r.empty, r.stale), (2, 1, 1))
        self.assertEqual(r.tokens_per_task, [950])
        md = utilisation.markdown(r)
        self.assertIn("| callers | 2 | 0 | 1 | 0 | 50% |", md)
        self.assertIn("Stale-answer rate: 50.0%", md)


if __name__ == "__main__":
    unittest.main()
