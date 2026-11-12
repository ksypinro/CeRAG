import json
import unittest

from cerag_eval import TaskRecord, TaskRecordError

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
    "strata": {"language": "rust", "scale": "M", "difficulty": "multi-file"},
    "canary": "CERAG-EVAL-CANARY-5d1e0c",
}


class TaskRecordTests(unittest.TestCase):
    def test_parses_the_appendix_c_example(self):
        r = TaskRecord.from_json(json.dumps(EXAMPLE))
        self.assertEqual(r.task_class, "T6")
        self.assertEqual(r.gold_context[0].end_line, 78)
        self.assertTrue(r.gold_context[0].verified_by_human)

    def test_rejects_bad_records(self):
        cases = [
            {**EXAMPLE, "class": "T9"},
            {**EXAMPLE, "base_commit": "abc123"},
            {**EXAMPLE, "tests": {}},
            {k: v for k, v in EXAMPLE.items() if k != "repo"},
            {**EXAMPLE, "gold_context": [{"path": "a", "start_line": 10, "end_line": 5}]},
        ]
        for bad in cases:
            with self.subTest(bad=bad):
                with self.assertRaises(TaskRecordError):
                    TaskRecord.from_dict(bad)


if __name__ == "__main__":
    unittest.main()
