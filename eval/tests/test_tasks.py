import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.tasks import TaskRecord, TaskRecordError, load_tasks

EXAMPLE = {
    "id": "t6-payments-000412",
    "class": "T6",
    "repo": "github.com/acme/payments",
    "base_commit": "4f2a9c1e8b7d6a5f4e3d2c1b0a9f8e7d6c5b4a39",
    "task": "Retries ignore the maximum elapsed time.",
    "gold_context": [
        {"path": "services/ledger/src/retry.rs", "start_line": 41, "end_line": 78,
         "symbol": "ledger::retry::with_backoff", "verified_by_human": True}
    ],
    "tests": {"fail_to_pass": ["ledger::tests::retry_respects_max_elapsed"], "hidden_from_agent": True},
    "environment": {"image": "rust:1.99", "test": "cargo test {tests}"},
    "strata": {"language": "rust", "scale": "M", "difficulty": "multi-file"},
    "canary": "CERAG-EVAL-CANARY-5d1e0c",
}


class TaskRecordTests(unittest.TestCase):
    def test_parses_the_appendix_c_example(self):
        r = TaskRecord.from_json(json.dumps(EXAMPLE))
        self.assertEqual(r.task_class, "T6")
        self.assertEqual(r.gold_context[0].end_line, 78)
        self.assertEqual(r.environment.image, "rust:1.99")
        self.assertEqual(TaskRecord.from_dict(r.to_dict()), r)

    def test_rejects_bad_records(self):
        cases = [
            {**EXAMPLE, "class": "T9"},
            {**EXAMPLE, "base_commit": "abc123"},
            {**EXAMPLE, "tests": {}},
            {k: v for k, v in EXAMPLE.items() if k != "environment"},
            {k: v for k, v in EXAMPLE.items() if k != "repo"},
            {**EXAMPLE, "gold_context": [{"path": "a", "start_line": 10, "end_line": 5}]},
            {**EXAMPLE, "class": "T1", "gold_context": []},
            {**EXAMPLE, "class": "T2"},
            {**EXAMPLE, "class": "T3"},
        ]
        for bad in cases:
            with self.subTest(bad=bad.get("class")):
                with self.assertRaises(TaskRecordError):
                    TaskRecord.from_dict(bad)

    def test_load_tasks_names_the_bad_line_and_rejects_duplicates(self):
        with tempfile.TemporaryDirectory() as d:
            p = Path(d, "t.jsonl")
            p.write_text(json.dumps(EXAMPLE) + "\n" + json.dumps(EXAMPLE) + "\n")
            with self.assertRaisesRegex(TaskRecordError, "t.jsonl:2: duplicate task id"):
                load_tasks([p])
            p.write_text(json.dumps(EXAMPLE) + "\n" + json.dumps({**EXAMPLE, "id": "x", "class": "T9"}) + "\n")
            with self.assertRaisesRegex(TaskRecordError, "t.jsonl:2: unknown task class"):
                load_tasks([p])


if __name__ == "__main__":
    unittest.main()
