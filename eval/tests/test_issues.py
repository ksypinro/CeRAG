"""The issue finder's seeded-fault suite (BP-57): one seeded fault per class, and each must be found.

Every case writes a run bundle by hand in the recorder's formats, with exactly one fault in it, and checks
that the finder reports that class with the trace and the evidence.
"""

import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval import issues
from cerag_eval.recorder import Bundle

GOLD = "src/pay/refund.py"
TRACE = "ab" * 16


def place(path, rank=1, a=1, b=9):
    return {"rank": rank, "path": path, "start_line": a, "end_line": b, "score": 1.0, "classes": 0}


def item(path, a=1, b=9):
    return {"citation": f"{path}:{a}-{b}@4f2a9c1", "trust": "R2", "data": {"kind": "snippet"}}


class Seeded:
    """Builds one bundle. By default the run failed, and nothing in the bundle explains why."""

    def __init__(self, name="t1.B1.shell.s0", score=0.0, cerag=True, answer="", error=None, expected=None):
        self.bundle = Bundle(Path(tempfile.mkdtemp(prefix="cerag-issues-")) / name)
        self.n = 0
        self.bundle.write_manifest(task={"id": "t1"}, gold_files=[GOLD], profile="B1" if cerag else "B0",
                                   harness="shell", seed=0, trace_id=TRACE,
                                   cerag={"version": "0"} if cerag else None, expected=expected or {})
        self.result = {"task_id": "t1", "score": score, "error": error, "grade": {}, "context": {}, "answer": answer}

    def _line(self, name, rec):
        self.n += 1
        with open(self.bundle.dir / name, "a") as f:
            f.write(json.dumps({"v": 1, "ts_ms": 1000 + self.n, "pid": 1, "seq": self.n, **rec}) + "\n")

    def tool(self, tool, args, results=(), near=(), status="ok", error_class=None, omitted=0, freshness="fresh",
             lag_commits=0, duration_ms=5.0, stages=None, cursor=False, parameter=None):
        """A CERAG tool call as the binary records it, with its cassette entry and the harness's call."""
        h = f"{abs(hash(json.dumps([tool, args], sort_keys=True))):032x}"[:32]
        self._line("events.jsonl", {
            "component": "tools", "event": "tool_called", "tool": tool, "request_hash": h, "status": status,
            "error_class": error_class, "duration_ms": duration_ms, "trace_id": TRACE, "stages": stages or {},
            "omitted": omitted, "freshness": freshness, "lag_commits": lag_commits, "cursor": cursor,
            "parameter": parameter, "generation": "g-1"})
        d = self.bundle.dir / "cassette" / "tools"
        d.mkdir(parents=True, exist_ok=True)
        response = {"code": error_class} if status == "error" else {
            "results": list(results), "near": list(near), "omitted": omitted, "trace_id": TRACE,
            "route": {"class": "concept", "paths": ["ranked"]}}
        (d / f"{h}.json").write_text(json.dumps({"tool": tool, "args": args, "is_error": status == "error",
                                                 "response": response}))
        self._line("cassette/index.jsonl", {"kind": "tool", "tool": tool, "hash": h})
        self.harness(f"cerag_{tool}", args, status)
        return self

    def harness(self, tool, args, status="ok"):
        self._line("events.jsonl", {"component": "harness", "event": "harness_tool_called", "tool": tool,
                                    "args": args, "status": status, "trace_id": TRACE})
        return self

    def decision(self, kind, **data):
        self._line("decisions.jsonl", {"tool": "search", "kind": kind, "trace_id": TRACE, "data": data})
        return self

    def done(self, **result):
        self.bundle._write("result.json", {**self.result, **result})
        return self.bundle


def classes(bundle):
    return [i.cls for i in issues.find(bundle)]


class SeededFaults(unittest.TestCase):
    def one(self, bundle, cls):
        found = [i for i in issues.find(bundle) if i.cls == cls]
        self.assertEqual(len(found), 1, f"{cls}: {classes(bundle)}")
        self.assertTrue(found[0].replay.startswith(("cerag replay ", "python3 -m cerag_eval replay ")))
        return found[0]

    def test_retrieval_miss(self):
        b = (Seeded().tool("search", {"query": "refund"}, results=[item("src/other.py")])
             .decision("candidates", lists=[{"path": "ranked", "count": 1, "top": [place("src/other.py")]}])
             .decision("fused", count=1, top=[place("src/other.py")])
             .decision("page", limit=10, returned=[place("src/other.py")], omitted=[], stopped_by="end").done())
        i = self.one(b, "retrieval miss")
        self.assertEqual(i.evidence["gold"], [GOLD])
        self.assertEqual(i.trace_ids, [TRACE])
        self.assertIn("--mode retrieval", i.replay)

    def test_answer_cut_off_is_the_cause_and_the_retrieval_chain_is_not_blamed(self):
        # The first live failure (BP-58): the gold file was opened, then the last turn spent its whole output
        # cap on hidden reasoning and left no answer.
        s = Seeded().tool("open", {"target": f"{GOLD}:1-9"}, results=[item(GOLD)])
        s._line("events.jsonl", {"component": "model", "event": "model_called", "stop_reason": "tool_use",
                                 "output_tokens": 80})
        s._line("events.jsonl", {"component": "model", "event": "model_called", "stop_reason": "max_tokens",
                                 "output_tokens": 4096})
        b = s.done()
        i = self.one(b, "answer cut off")
        self.assertIn("4096", i.detail)
        self.assertEqual(i.evidence["cut_turns"], 1)
        self.assertNotIn("unused evidence", classes(b))
        # With an answer, a cut turn earlier in the run is not the cause.
        s2 = Seeded(answer="src/other.py:1-2").tool("search", {"query": "x"}, results=[item("src/other.py")])
        s2._line("events.jsonl", {"component": "model", "event": "model_called", "stop_reason": "max_tokens",
                                  "output_tokens": 4096})
        self.assertNotIn("answer cut off", classes(s2.done()))

    def test_a_run_that_never_answered_is_blamed_on_its_budget_not_on_unused_evidence(self):
        b = Seeded(error="budget exhausted").tool("open", {"target": f"{GOLD}:1-9"}, results=[item(GOLD)]).done()
        self.assertIn("budget exhausted", classes(b))
        self.assertNotIn("unused evidence", classes(b))

    def test_format_miss_when_an_answer_lacks_its_json(self):
        s = Seeded(answer=f"The bug is in {GOLD}:1-9, where the loop copies the original request.")
        s.bundle.write_manifest(task={"id": "t1", "class": "T1"}, gold_files=[GOLD], profile="B1", harness="shell",
                                seed=0, trace_id=TRACE, cerag={"version": "0"}, expected={})
        b = s.tool("open", {"target": f"{GOLD}:1-9"}, results=[item(GOLD)]).done()
        i = self.one(b, "format miss")
        self.assertEqual(i.evidence["expected_key"], "locations")
        self.assertNotIn("wrong answer with evidence", classes(b))

    def test_ranking_miss(self):
        b = (Seeded().tool("search", {"query": "refund", "limit": 1}, results=[item("src/other.py")], omitted=1)
             .decision("fused", count=2, top=[place("src/other.py"), place(GOLD, 2)])
             .decision("page", limit=1, returned=[place("src/other.py")], omitted=[place(GOLD, 2)],
                       stopped_by="limit").done())
        self.assertEqual(self.one(b, "ranking miss").evidence["gold"], [GOLD])
        self.assertNotIn("retrieval miss", classes(b))

    def test_cut_by_cap(self):
        b = (Seeded().tool("search", {"query": "refund"}, results=[item("src/other.py")], omitted=1)
             .decision("fused", count=2, top=[place("src/other.py"), place(GOLD, 2)])
             .decision("page", limit=10, returned=[place("src/other.py")], omitted=[place(GOLD, 2)],
                       stopped_by="tokens").done())
        self.assertEqual(self.one(b, "cut by cap").evidence["gold"], [GOLD])
        self.assertNotIn("ranking miss", classes(b))

    def test_wrong_route_from_a_near_miss_and_from_a_label(self):
        b = Seeded().tool("search", {"query": "refund.py"}, results=[], near=[item(GOLD)]).done()
        self.assertEqual(self.one(b, "wrong route").evidence["gold_in_near"], [GOLD])
        b = (Seeded(score=1.0, expected={"route": "identifier"})
             .decision("route", query="RefundPolicy", **{"class": "concept"}, overridden=False).done())
        self.assertEqual(self.one(b, "wrong route").evidence["expected"], "identifier")

    def test_wrong_tool_from_a_label_and_from_a_shell_call(self):
        b = Seeded(score=1.0, expected={"tool": "symbol"}).tool("search", {"query": "RefundPolicy"}).done()
        self.assertEqual(self.one(b, "wrong tool").evidence["expected"], "symbol")
        b = Seeded(score=1.0).tool("search", {"query": "x"}).harness("Bash", {"command": "rg refund"}).done()
        self.assertEqual(self.one(b, "wrong tool").evidence["tools"], ["Bash"])

    def test_unused_evidence(self):
        b = (Seeded(answer="It is in src/other.py:1-9.").tool("search", {"query": "refund"}, results=[item(GOLD)])
             .tool("open", {"target": f"{GOLD}:1-9"}).done())
        i = self.one(b, "unused evidence")
        self.assertEqual(i.evidence["opened"], [GOLD])
        self.assertNotIn("retrieval miss", classes(b))

    def test_wrong_answer_with_evidence(self):
        b = (Seeded(answer=f"The refund is computed in {GOLD}:1-9.")
             .tool("search", {"query": "refund"}, results=[item(GOLD)]).done())
        self.assertEqual(self.one(b, "wrong answer with evidence").evidence["gold_cited"], [GOLD])

    def test_stale_index(self):
        b = Seeded(score=1.0).tool("search", {"query": "x"}, freshness="stale", lag_commits=31).done()
        i = self.one(b, "stale index")
        self.assertEqual(i.evidence["lag_commits"], 31)
        self.assertFalse(i.failed_run)

    def test_tool_error(self):
        b = (Seeded(score=1.0).tool("open", {"target": 7}, status="error", error_class="invalid_params",
                                    parameter="target").done())
        i = self.one(b, "tool error")
        self.assertEqual((i.evidence["tool"], i.evidence["error_class"], i.evidence["parameters"]),
                         ("open", "invalid_params", ["target"]))
        self.assertTrue(i.replay.startswith("cerag replay "))

    def test_loop_by_repetition_and_by_never_paging(self):
        s = Seeded(score=1.0)
        for _ in range(3):
            s.tool("search", {"query": "refund"})
        self.assertEqual(self.one(s.done(), "loop").evidence["repeats"], 3)
        s = Seeded(score=1.0)
        for q in ("a", "b", "c"):
            s.tool("search", {"query": q}, omitted=40)
        self.assertEqual(self.one(s.done(), "loop").evidence["calls"], 3)

    def test_budget_exhausted(self):
        b = Seeded(error="budget exhausted").tool("search", {"query": "x"}).done(tool_calls=40)
        self.assertEqual(self.one(b, "budget exhausted").evidence["tool_calls"], 40)
        self.assertNotIn("harness fault", classes(b))

    def test_slow_stage(self):
        b = (Seeded(score=1.0).tool("search", {"query": "x"}, duration_ms=900.0,
                                    stages={"resolve": 20.0, "fetch": 850.0, "render": 30.0}).done())
        i = self.one(b, "slow stage")
        self.assertEqual((i.evidence["stage"], i.evidence["objective_ms"]), ("fetch", 300))

    def test_harness_fault(self):
        b = Seeded(error="RuntimeError: cerag mcp exited").done(grade={"exception": "Traceback ..."})
        self.assertEqual(classes(b), ["harness fault"])

    def test_a_shell_tool_run_uses_the_graded_context(self):
        b = Seeded(cerag=False).harness("search", {"pattern": "refund"}).done(context={"explored_recall": 0.0})
        self.one(b, "retrieval miss")
        b = Seeded(cerag=False).harness("read_file", {"path": GOLD}).done(context={"explored_recall": 1.0})
        self.one(b, "unused evidence")

    def test_a_clean_passing_run_has_no_issues(self):
        b = (Seeded(score=1.0, answer=f"{GOLD}:1-9").tool("search", {"query": "refund"}, results=[item(GOLD)])
             .tool("open", {"target": f"{GOLD}:1-9"}).done())
        self.assertEqual(classes(b), [])

    def test_every_class_in_the_taxonomy_has_a_seeded_case(self):
        names = [name.removeprefix("test_") for name in dir(self) if name.startswith("test_")]
        covered = {c for c in issues.CLASSES if any(n.startswith(c.replace(" ", "_")) for n in names)}
        self.assertEqual(set(issues.CLASSES) - covered, set())


class Sweep(unittest.TestCase):
    def test_classes_are_ranked_by_failed_runs_and_written_to_disk(self):
        root = Path(tempfile.mkdtemp(prefix="cerag-sweep-"))
        runs = []
        for n in range(3):
            s = Seeded(name=f"miss{n}")
            runs.append(s.tool("search", {"query": f"q{n}"}, results=[item("src/other.py")]).done())
        slow = Seeded(name="slow", score=1.0).tool("search", {"query": "x"}, duration_ms=901.0, stages={"fetch": 900.0})
        runs.append(slow.done())
        for b in runs:
            b.dir.rename(root / b.dir.name)
        report = issues.sweep([root])
        self.assertEqual((report["bundles"], report["failed_runs"]), (4, 3))
        self.assertEqual([c["class"] for c in report["classes"]], ["retrieval miss", "slow stage"])
        self.assertEqual(report["classes"][0]["failed_runs"], 3)
        self.assertEqual(report["failed_runs_without_an_issue"], [])
        j, m = issues.write(report, root)
        self.assertIn("| 1 | retrieval miss | 3 | 3 |", m.read_text())
        self.assertTrue((root / "miss0" / "issues.json").exists())


if __name__ == "__main__":
    unittest.main()
