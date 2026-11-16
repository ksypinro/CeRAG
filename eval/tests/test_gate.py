"""Tool selection, failure attribution and the M1 gate (BP-13), offline."""

import csv
import random
import tempfile
import unittest
from collections import Counter
from pathlib import Path

from cerag_eval import attribution, gate, toolsel
from cerag_eval.model import ScriptedClient
from cerag_eval.profiles import CORE_TOOLS
from cerag_eval.report import build_report, write_report
from cerag_eval.stats import wilson

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = ROOT / "docs/tools/manifest.json"
SET = ROOT / "eval/sets/tool-selection.jsonl"


def use(name, **inp):
    return [{"type": "tool_use", "id": "x", "name": name, "input": inp}]


class ToolSelection(unittest.TestCase):
    def test_the_labelled_set_covers_every_core_tool(self):
        items = toolsel.load_set(SET)
        counts = Counter(i.tool for i in items)
        self.assertEqual(set(counts), set(CORE_TOOLS))
        self.assertTrue(all(n >= 3 for n in counts.values()), counts)
        full = toolsel.load_set(SET, "full")
        self.assertEqual(
            len(full) - len(items), 31, "graph, dependencies, tests, impact, context_pack, validate, issues and index_status count only for full"
        )

    def test_choices_are_scored_with_intervals_recall_and_misses(self):
        items = [toolsel.Item("overview please", "repo_map"), toolsel.Item("open src/a.py lines 3-9", "open",
                                                                             {"target": "src/a.py:3-9"}),
                 toolsel.Item("who wrote line 4", "history")]
        client = ScriptedClient([use("cerag_repo_map"), use("cerag_open", target="src/a.py:3-9/"), use("cerag_search")])
        sel = toolsel.shell_selector(client, MANIFEST, descriptions={"search": "VARIANT"})
        choices = toolsel.evaluate(items, {"shell": sel}, workers=1)
        self.assertEqual([c.correct for c in choices], [True, True, False])
        self.assertTrue(choices[1].args_match, "argument values compared loosely")
        tools = client.calls[0]["tools"]
        self.assertEqual(len(tools), 8)
        self.assertEqual(next(t for t in tools if t["name"] == "cerag_search")["description"], "VARIANT")
        s = toolsel.summary(choices)["shell"]
        self.assertAlmostEqual(s["accuracy"], 2 / 3)
        self.assertFalse(s["passes"])
        with tempfile.TemporaryDirectory() as d:
            md = toolsel.write(choices, Path(d)).read_text()
            self.assertIn("`history` → `search`", md)
            self.assertEqual(len(toolsel.load_choices(Path(d) / "toolsel.jsonl")), 3)

    def test_a_model_that_answers_in_prose_or_raises_is_a_miss(self):
        items = [toolsel.Item("q", "tree")]
        sel = toolsel.shell_selector(ScriptedClient(["I would use tree"]), MANIFEST)
        self.assertEqual(toolsel.evaluate(items, {"shell": sel})[0].error, "no tool call")

        def boom(q):
            raise RuntimeError("API down")
        c = toolsel.evaluate(items, {"x": boom})[0]
        self.assertFalse(c.correct)
        self.assertIn("API down", c.error)

    def test_first_call_in_cli_streams(self):
        claude = [{"type": "assistant", "message": {"content": [
            {"type": "tool_use", "name": "mcp__cerag__cerag_symbol", "input": {"name": "X"}}]}}]
        self.assertEqual(toolsel.first_cerag_call(claude, "claude-code")[0], "symbol")
        codex = [{"type": "item.completed", "item": {"type": "command_execution", "command": "rg X"}},
                 {"type": "item.completed", "item": {"type": "mcp_tool_call", "tool": "cerag_search", "arguments": "{}"}}]
        self.assertEqual(toolsel.first_cerag_call(codex, "codex")[0], "shell", "a shell call first is a miss")
        self.assertEqual(toolsel.first_cerag_call([{"type": "_timeout"}], "codex")[2], "_timeout")

    def test_wilson_intervals(self):
        e = wilson(36, 36)
        self.assertEqual(e.mean, 1.0)
        self.assertLess(e.low, 1.0)
        self.assertGreater(e.low, 0.85)
        self.assertEqual(wilson(0, 0).n, 0)


def row(task, profile="B1", harness="shell", seed=0, score=0.0, cls="T1", explored=None, cited=None, error=None,
        grade=None, precision=None, tokens=1000):
    return {"task_id": task, "profile": profile, "harness": harness, "seed": seed, "score": score, "class": cls,
            "context": {"explored_recall": explored, "cited_recall": cited, "explored_precision": precision},
            "error": error, "grade": grade or {}, "input_tokens": tokens, "output_tokens": 0, "strata": {},
            "tool_calls": 3, "cost_usd": None, "shortcut_flags": []}


class Attribution(unittest.TestCase):
    def test_each_rule_assigns_one_primary_cause(self):
        cases = {
            "environment failure": row("a", error="RuntimeError: cerag mcp exited"),
            "edit failure": row("b", cls="T6"),
            "retrieval miss": row("c", explored=0.0, error="budget exhausted"),
            "retrieved but not used": row("d", explored=1.0, cited=0.0),
            "wrong reasoning": row("e", explored=1.0, cited=1.0),
        }
        for cause, r in cases.items():
            self.assertEqual(attribution.attribute(r)[0], cause, r)
        self.assertIn("budget", attribution.attribute(cases["retrieval miss"])[1])
        self.assertIsNone(attribution.attribute(row("f", score=1.0)))
        self.assertIsNone(attribution.attribute(row("g", score=float("nan"))), "ungraded runs are not failures")
        self.assertEqual(attribution.attribute(row("h", grade={"exception": "x"}))[0], "environment failure")

    def test_review_sample_overrides_and_reports_agreement(self):
        rows = [row(f"t{i}", explored=0.0) for i in range(8)] + [row(f"u{i}", explored=1.0, cited=1.0) for i in range(8)]
        with tempfile.TemporaryDirectory() as d:
            path = attribution.review_sample(rows, Path(d), per_config=4)
            with open(path, newline="") as f:
                recs = list(csv.DictReader(f))
            self.assertEqual(len(recs), 4)
            self.assertEqual(Counter(r["auto_cause"] for r in recs),
                             Counter({"retrieval miss": 2, "wrong reasoning": 2}), "stratified by cause")
            recs[0]["reviewed_cause"] = "flawed task"
            recs[1]["reviewed_cause"] = recs[1]["auto_cause"]
            with open(path, "w", newline="") as f:
                w = csv.DictWriter(f, fieldnames=list(recs[0]))
                w.writeheader()
                w.writerows(recs)
            stats = attribution.apply_review(rows, path)
            self.assertEqual(stats, {"reviewed": 2, "agreement": 0.5})
            self.assertIn("flawed task", {r["failure"]["cause"] for r in rows if "failure" in r})
            recs[2]["reviewed_cause"] = "bad luck"
            with open(path, "w", newline="") as f:
                w = csv.DictWriter(f, fieldnames=list(recs[0]))
                w.writeheader()
                w.writerows(recs)
            with self.assertRaises(ValueError):
                attribution.apply_review(rows, path)

    def test_reports_carry_the_attribution_table(self):
        rows = [row("a", profile="B0", explored=0.0), row("a", explored=1.0, cited=1.0), row("b", score=1.0)]
        md, _ = build_report(rows)
        self.assertIn("## Failure attribution", md)
        self.assertIn("| B1 · shell | 2 | 1 | 0 | 0 | 1 |", md)
        with tempfile.TemporaryDirectory() as d:
            self.assertIn("Failure attribution", write_report(rows, Path(d)).read_text())


def gate_rows(harnesses=("shell", "claude-code", "codex"), n=120, b1_precision=0.6, b0_precision=0.3,
              b1_tokens=8000, b0_tokens=12000, b1_success=0.7, b0_success=0.7, seed=0):
    rng = random.Random(seed)
    rows = []
    for h in harnesses:
        for t in range(n):
            cls = ("T1", "T2", "T3")[t % 3]
            for prof, prec, tok, succ in (("B0", b0_precision, b0_tokens, b0_success),
                                          ("B1", b1_precision, b1_tokens, b1_success)):
                rows.append(row(f"task{t}", profile=prof, harness=h, cls=cls,
                                score=1.0 if rng.random() < succ else 0.0,
                                precision=min(1.0, max(0.0, prec + rng.uniform(-0.15, 0.15))),
                                tokens=int(tok * rng.uniform(0.8, 1.2))))
    return rows


TS_OK = {h: {"n": 36, "accuracy": 0.94, "low": 0.82, "high": 0.98} for h in ("shell", "claude-code", "codex")}


class Gate(unittest.TestCase):
    def test_go_when_every_criterion_passes_on_three_harnesses(self):
        g = gate.evaluate(gate_rows(), TS_OK)
        self.assertEqual(g.verdict, "GO", g.reasons)
        self.assertTrue(all(h.passes for h in g.harnesses))
        md = gate.record(g)
        self.assertIn("**Verdict: GO**", md)
        self.assertIn("| Decision (go, stop, rerun) | |", md)

    def test_stop_when_b1_is_worse_on_precision_or_tokens_or_tool_selection(self):
        self.assertEqual(gate.evaluate(gate_rows(b1_precision=0.2), TS_OK).verdict, "STOP")
        self.assertEqual(gate.evaluate(gate_rows(b1_tokens=15000), TS_OK).verdict, "STOP")
        bad = {**TS_OK, "codex": {"n": 36, "accuracy": 0.83, "low": 0.68, "high": 0.92}}
        g = gate.evaluate(gate_rows(), bad)
        self.assertEqual(g.verdict, "STOP")
        self.assertIn("tool selection fails on codex", g.reasons)

    def test_success_must_be_no_worse_within_the_margin(self):
        self.assertEqual(gate.evaluate(gate_rows(b1_success=0.3), TS_OK).verdict, "STOP")

    def test_small_samples_and_missing_harnesses_are_inconclusive(self):
        g = gate.evaluate(gate_rows(n=30), TS_OK)
        self.assertEqual(g.verdict, "INCONCLUSIVE")
        self.assertTrue(any("fewer than 100" in r for r in g.reasons))
        g = gate.evaluate(gate_rows(harnesses=("shell", "codex")), TS_OK)
        self.assertEqual(g.verdict, "INCONCLUSIVE")
        self.assertIn("2 harnesses measured, 3 required", g.reasons)
        g = gate.evaluate(gate_rows(), None)
        self.assertEqual(g.verdict, "INCONCLUSIVE", "tool selection not run is not a pass")

    def test_not_run_without_both_profiles(self):
        self.assertEqual(gate.evaluate([], None).verdict, "not run")
        only_b0 = [r for r in gate_rows() if r["profile"] == "B0"]
        self.assertEqual(gate.evaluate(only_b0, TS_OK).verdict, "not run")

    def test_written_record(self):
        with tempfile.TemporaryDirectory() as d:
            path = gate.write(gate.evaluate(gate_rows(), TS_OK), Path(d))
            self.assertTrue((Path(d) / "gate.json").exists())
            self.assertIn("context precision", path.read_text())


if __name__ == "__main__":
    unittest.main()
