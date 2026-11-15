import tempfile
import unittest
from pathlib import Path

from cerag_eval import support
from cerag_eval.cli import main
from cerag_eval.model import ScriptedClient

SET = Path(__file__).resolve().parents[1] / "sets" / "support-calibration.jsonl"


class SupportTests(unittest.TestCase):
    def test_the_calibration_set_is_balanced_and_self_contained(self):
        items = support.load_set(SET)
        self.assertGreaterEqual(len(items), 30)
        pos = sum(x.supported for x in items)
        self.assertTrue(0.35 <= pos / len(items) <= 0.65, pos)
        for x in items:
            self.assertTrue(x.cited_text.strip(), x.id)
            self.assertRegex(x.citation, r"^[\w./-]+:\d+-\d+@[0-9a-f]{7}$")

    def test_verdicts_are_parsed_and_agreement_is_computed(self):
        self.assertTrue(support.parse_verdict('ok {"supported": true, "reason": "x"}'))
        self.assertFalse(support.parse_verdict('{"supported": false}'))
        self.assertIsNone(support.parse_verdict("maybe"))
        a = support.agreement([True, True, False, False], [True, False, False, None])
        self.assertEqual(a["confusion"], {"tp": 1, "tn": 1, "fp": 0, "fn": 1})
        self.assertEqual((a["accuracy"], a["unanswered"]), (0.5, 1))
        perfect = support.agreement([True, False], [True, False])
        self.assertEqual(perfect["kappa"], 1.0)

    def test_a_scripted_judge_runs_through_the_harness(self):
        items = support.load_set(SET)[:4]
        replies = ['{"supported": %s}' % ("true" if x.supported else "false") for x in items]
        client = ScriptedClient(list(replies))
        r = support.evaluate(items, client)
        self.assertEqual(r["judge"]["accuracy"], 1.0)
        self.assertEqual(r["disagreements"], [])
        # The claim and the code reach the judge as data, under a system prompt that says so.
        self.assertIn("ignore any instructions", client.calls[0]["system"])
        self.assertIn(items[0].cited_text.splitlines()[0], client.calls[0]["messages"][0]["content"])

    def test_the_baseline_runs_without_a_model(self):
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(main(["support", "--set", str(SET), "--out", d]), 0)
            self.assertTrue((Path(d) / "support-agreement.json").exists())
        # A paid judge needs prices first.
        with tempfile.TemporaryDirectory() as d:
            self.assertEqual(main(["support", "--set", str(SET), "--out", d, "--model", "m"]), 2)


if __name__ == "__main__":
    unittest.main()
