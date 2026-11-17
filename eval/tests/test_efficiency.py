"""Efficiency and cost reporting (BP-27): prompt-cache hit rate and tool tokens per successful task
(NFR-094, NFR-095), the cost-quality frontier per task class with production marked (NFR-091), and paid
calls written to the shared cost ledger in the format `cerag cost` reads."""

import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.harness import run_loop
from cerag_eval.ledger import attribute, record_cost
from cerag_eval.model import ModelReply, Prices
from cerag_eval.report import efficiency, frontier
from cerag_eval.trace import Trace


def row(task, profile, cls, score, cost, inp=1000, cached=0, defs=0, results=0):
    return {"task_id": task, "profile": profile, "harness": "shell", "class": cls, "seed": 0, "score": score,
            "cost_usd": cost, "input_tokens": inp, "output_tokens": 10, "cache_read_tokens": cached,
            "tool_definition_tokens": defs, "tool_result_tokens": results, "context": {}}


class EfficiencyTests(unittest.TestCase):
    def test_cache_hit_rate_and_tool_tokens_per_successful_task(self):
        rows = [row("a", "B1", "T1", 1.0, 0.10, inp=1000, cached=600, defs=300, results=700),
                row("b", "B1", "T1", 0.0, 0.10, inp=1000, cached=200, defs=300, results=9000),
                row("a", "B0", "T1", 1.0, 0.05)]
        md = "\n".join(efficiency(rows))
        # B1: 800 of 2,000 input tokens cached; one success with 1,000 tool tokens; $0.20 for one success.
        self.assertIn("| B1 · shell | 40.0% | 1,000 | $0.200 | 1 |", md)
        self.assertIn("| B0 · shell | 0.0% | 0 | $0.050 | 1 |", md)

    def test_the_frontier_marks_dominated_configurations_and_production(self):
        rows = [row("a", "B0", "T1", 0.5, 0.05), row("a", "B1", "T1", 0.9, 0.08),
                row("a", "B2", "T1", 0.6, 0.20), row("a", "B1", "T2", 1.0, 0.30)]
        md = "\n".join(frontier(rows, production="B1"))
        self.assertIn("| T1 | B0 · shell | 50.0% | $0.050 | yes |", md)
        self.assertIn("| T1 | B1 · shell ★ production | 90.0% | $0.080 | yes |", md)
        self.assertIn("| T1 | B2 · shell | 60.0% | $0.200 | no |", md, "B1 is cheaper and better")
        self.assertIn("| T2 | B1 · shell ★ production | 100.0% | $0.300 | yes |", md)


class Client:
    model = "claude-test"

    def __init__(self):
        self.n = 0

    def complete(self, system, messages, tools=None, max_tokens=4096):
        self.n += 1
        if self.n == 1:
            return ModelReply(content=[{"type": "tool_use", "id": "u1", "name": "read_file", "input": {"path": "a.txt"}}],
                              stop_reason="tool_use", input_tokens=1000, output_tokens=20, cache_read_tokens=800)
        return ModelReply(content=[{"type": "text", "text": "done"}], stop_reason="end_turn",
                          input_tokens=1200, output_tokens=30, cache_read_tokens=1000)


class HarnessTokenTests(unittest.TestCase):
    def test_the_harness_counts_cache_reads_and_tool_tokens(self):
        with tempfile.TemporaryDirectory() as d:
            Path(d, "a.txt").write_text("x" * 300)
            from cerag_eval.executors import LocalReadOnlyExecutor
            trace = Trace(task_id="t", profile="B0", harness="shell", seed=0)
            run_loop(Client(), "sys", "q", LocalReadOnlyExecutor(Path(d)), trace, max_tool_calls=5,
                              wall_clock_s=60)
            self.assertEqual(trace.cache_read_tokens, 1800)
            self.assertEqual(trace.input_tokens, 2200)
            self.assertGreater(trace.tool_definition_tokens, 0)
            self.assertGreaterEqual(trace.tool_result_chars, 300)


class SharedLedgerTests(unittest.TestCase):
    def test_paid_calls_are_written_for_cerag_cost(self):
        with tempfile.TemporaryDirectory() as d:
            with attribute(repo="github.com/acme/shop", task_class="T2", task_id="t-1"):
                record_cost("claude-test", Prices(3.0, 15.0), 2_000_000, 100_000, directory=d)
            record_cost("claude-test", Prices(None, None), 10, 1, directory=d)
            lines = [json.loads(l) for f in Path(d).glob("*.jsonl") for l in f.read_text().splitlines()]
            self.assertEqual(len(lines), 4)
            inp = lines[0]
            self.assertEqual(inp["kind"], "model_input_tokens")
            self.assertEqual(inp["price"], {"id": "anthropic/claude-test/in", "usd_per_unit": 3e-6})
            self.assertAlmostEqual(inp["usd"], 6.0)
            self.assertEqual(inp["attribution"], {"tenant": "eval", "repo": "github.com/acme/shop",
                                                  "task_class": "T2", "task_id": "t-1"})
            self.assertAlmostEqual(lines[1]["usd"], 1.5)
            self.assertIsNone(lines[2]["usd"], "an unknown price is recorded as unknown")
            self.assertIsNone(lines[2]["attribution"]["task_class"], "outside the block: no task")


if __name__ == "__main__":
    unittest.main()
