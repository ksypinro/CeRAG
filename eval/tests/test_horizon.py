import math
import unittest
from pathlib import Path

from cerag_eval.horizon import report_horizons
from cerag_eval.stats import task_horizons
from cerag_eval.tasks import TaskRecord, TaskRecordError

from helpers import t1_task


class HorizonTests(unittest.TestCase):
    def test_known_logistic_horizons_and_task_bootstrap(self):
        points = [
            (minutes, 1 / (1 + (minutes / 60) ** 2))
            for minutes in range(10, 181, 4)
        ]
        report = task_horizons(points, iterations=100)
        for p, expected in (("50%", 60), ("80%", 30)):
            fit = report["horizons"][p]
            self.assertAlmostEqual(fit["minutes"], expected)
            low, high = fit["confidence_interval_95"]
            self.assertAlmostEqual(low, expected)
            self.assertAlmostEqual(high, expected)
            self.assertEqual(fit["valid_draws"], 100)
            self.assertFalse(fit["extrapolated"])

    def test_different_configurations_and_repeated_seeds(self):
        rows = [
            dict(task_id="t", profile="B0", harness="shell", model=model, score=score)
            for model in ("first", "second") for score in (0.0, 1.0)
        ]
        rows.append({**rows[0], "shortcut_flags": ["shortcut"]})
        report = report_horizons(rows, {"t": 10}, iterations=10)
        self.assertEqual([r["tasks"] for r in report], [1, 1])
        self.assertEqual([r["model"] for r in report], ["first", "second"])
        self.assertEqual([r["excluded_runs"] for r in report], [1, 0])
        self.assertTrue(all(r["reason"] == "too few tasks for a meaningful interval" for r in report))
        self.assertTrue(all(not r["horizons"] for r in report))

    def test_degenerate_and_increasing_data(self):
        for y in ([True] * 15, [i > 7 for i in range(15)], [i < 7 for i in range(15)]):
            with self.subTest(y=y):
                report = task_horizons(zip(range(1, 16), y), iterations=10)
                self.assertEqual(report["reason"], "no identifiable decreasing logistic fit")
                self.assertFalse(report["horizons"])

    def test_task_duration_validation(self):
        task = t1_task(Path("/fixture"), "a" * 40)
        for minutes in (0, -1, True, "3", math.inf, math.nan):
            with self.subTest(minutes=minutes):
                with self.assertRaises(TaskRecordError):
                    TaskRecord.from_dict({**task, "human_minutes": minutes})
        self.assertEqual(TaskRecord.from_dict({**task, "human_minutes": 5}).to_dict()["human_minutes"], 5)
