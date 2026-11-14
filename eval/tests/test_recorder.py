"""The flight recorder's harness half (BP-57): bundles, cassettes, replay, the ledger and the budget guard.

The end-to-end tests need the `cerag` binary (`CERAG_BIN`, `target/debug/cerag` or `cerag` on the PATH)
and are skipped without it.
"""

import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval import issues, replay
from cerag_eval.adapters import ShellHarnessAdapter
from cerag_eval.ledger import BudgetExceeded, BudgetGuard, GuardedClient, Ledger, PriceUnknown, estimate_run_usd
from cerag_eval.model import Prices, ScriptedClient
from cerag_eval.recorder import Bundle, Divergence, RecordingClient, ReplayClient, explain_divergence
from cerag_eval.runner import RunSpec, run
from cerag_eval.tasks import TaskRecord, read_jsonl

from helpers import make_repo, t1_task
from test_b1 import BIN, tool

ANSWER = 'The bug is in calc.py:8-10. {"locations": ["calc.py:8-10"]}'


def tmp() -> Path:
    return Path(tempfile.mkdtemp(prefix="cerag-recorder-"))


class Cassettes(unittest.TestCase):
    def test_a_recorded_run_replays_exactly_and_a_changed_input_diverges(self):
        bundle = Bundle(tmp())
        client = RecordingClient(ScriptedClient([[tool(1, "search", pattern="divide")], "done"], model="m"), bundle,
                                 Prices(1.0, 2.0))
        messages = [{"role": "user", "content": "find it"}]
        first = client.complete("sys", messages, tools=[{"name": "search"}])
        messages += [{"role": "assistant", "content": first.content},
                     {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "calc.py:8"}]}]
        client.complete("sys", messages, tools=[{"name": "search"}])
        self.assertEqual(len(bundle.model_requests()), 2)
        self.assertAlmostEqual(bundle.ledger[0]["usd"], (100 * 1.0 + 20 * 2.0) / 1e6)

        again = ReplayClient(bundle, model="m")
        self.assertEqual(again.complete("sys", messages[:1], tools=[{"name": "search"}]).content, first.content)
        self.assertEqual(again.complete("sys", messages, tools=[{"name": "search"}]).text, "done")

        changed = json.loads(json.dumps(messages))
        changed[2]["content"][0]["content"] = "calc.py:9"
        diverging = ReplayClient(bundle, model="m")
        diverging.complete("sys", messages[:1], tools=[{"name": "search"}])
        with self.assertRaises(Divergence) as d:
            diverging.complete("sys", changed, tools=[{"name": "search"}])
        self.assertEqual(d.exception.turn, 1)
        self.assertEqual(d.exception.detail["kind"], "tool_result_changed")
        self.assertEqual(d.exception.detail["tool"], "search")
        self.assertTrue(any("calc.py:9" in line for line in d.exception.detail["diff"]))

    def test_divergence_names_what_changed(self):
        req = {"model": "m", "system": "s", "messages": [{"role": "user", "content": "q"}], "tools": [], "max_tokens": 1}
        self.assertEqual(explain_divergence(None, req)["kind"], "extra_turn")
        self.assertEqual(explain_divergence({**req, "system": "other"}, req)["kind"], "system_changed")
        self.assertEqual(explain_divergence({**req, "tools": [{"name": "x"}]}, req)["kind"], "tools_changed")


class Budget(unittest.TestCase):
    def test_the_guard_refuses_the_call_that_would_pass_the_cap(self):
        ledger = Ledger(tmp() / "ledger.json", cap_usd=0.001)
        guard = BudgetGuard(ledger, Prices(input_per_mtok=1.0, output_per_mtok=1.0))
        inner = ScriptedClient(["a", "b", "c"])  # each reply reports 100 input and 20 output tokens: $0.00012
        client = GuardedClient(inner, guard)
        # Worst case of a call: about 13 input tokens and 4 output tokens, $0.000017.
        for _ in range(3):
            client.complete("s", [{"role": "user", "content": "q"}], max_tokens=4)
        self.assertAlmostEqual(ledger.spent_usd, 3 * 0.00012)
        with self.assertRaises(BudgetExceeded):
            # Worst case $0.0009 for the output alone, with $0.00064 left.
            client.complete("s", [{"role": "user", "content": "q"}], max_tokens=900)
        self.assertEqual(len(inner.calls), 3, "the refused call was never sent")
        self.assertEqual(len(ledger.state()["entries"]), 3)

    def test_a_step_ceiling_is_enforced_and_spend_persists_across_processes(self):
        path = tmp() / "ledger.json"
        prices = Prices(1.0, 1.0)
        smoke = BudgetGuard(Ledger(path, cap_usd=20.0), prices, step="smoke", step_ceiling_usd=0.0002)
        client = GuardedClient(ScriptedClient(["a", "b"]), smoke)
        client.complete("s", [{"role": "user", "content": "q"}], max_tokens=4)
        with self.assertRaises(BudgetExceeded):
            client.complete("s", [{"role": "user", "content": "q"}], max_tokens=100)
        reopened = Ledger(path)
        self.assertAlmostEqual(reopened.spent_usd, 0.00012)
        self.assertAlmostEqual(reopened.spent_in("smoke"), 0.00012)
        self.assertEqual(reopened.cap_usd, 20.0)
        with self.assertRaises(ValueError):
            Ledger(path, cap_usd=50.0)  # a ledger with entries keeps its cap

    def test_an_unknown_price_is_an_error_and_estimates_gate_a_run(self):
        ledger = Ledger(tmp() / "ledger.json", cap_usd=20.0)
        with self.assertRaises(PriceUnknown):
            GuardedClient(ScriptedClient(["a"]), BudgetGuard(ledger, Prices())).complete("s", [], max_tokens=10)
        guard = BudgetGuard(ledger, Prices(2.0, 2.0), step="main", step_ceiling_usd=13.0)
        self.assertAlmostEqual(estimate_run_usd(Prices(2.0, 2.0), runs=80, tokens_per_run=50_000), 8.0)
        guard.preflight(8.0)
        with self.assertRaises(BudgetExceeded):
            guard.preflight(13.5)


@unittest.skipUnless(BIN, "needs the cerag binary")
class EndToEnd(unittest.TestCase):
    def setUp(self):
        import os
        self._old = os.environ.get("CERAG_BIN")
        os.environ["CERAG_BIN"] = BIN
        self.repo, self.base, _ = make_repo()
        self.task = TaskRecord.from_dict(t1_task(self.repo, self.base))

    def tearDown(self):
        import os
        if self._old is None:
            os.environ.pop("CERAG_BIN", None)
        else:
            os.environ["CERAG_BIN"] = self._old

    def _run(self, replies) -> tuple[Path, dict]:
        out = tmp()
        adapter = ShellHarnessAdapter(ScriptedClient(replies, model="scripted"), prices=Prices(0.0, 0.0))
        results = run(RunSpec(tasks=[self.task], profiles=["B1"], adapters={"shell": adapter}, seeds=1, out_dir=out))
        return out, list(read_jsonl(results))[0]

    def test_a_run_writes_a_complete_bundle_and_replays_exactly_at_no_cost(self):
        out, row = self._run([[tool(1, "cerag_search", query="divide")],
                              [tool(2, "cerag_open", target="calc.py:8-10")], ANSWER])
        bundle = Bundle(row["bundle"])
        for name in ("manifest.json", "events.jsonl", "decisions.jsonl", "spans.jsonl", "metrics.json",
                     "ledger.json", "result.json", "cassette/index.jsonl", "processes.jsonl"):
            self.assertTrue((bundle.dir / name).exists(), name)
        manifest = bundle.manifest()
        self.assertEqual(manifest["gold_files"], ["calc.py"])
        self.assertTrue(manifest["cerag"]["tool_manifest_hash"])
        events = bundle.events()
        kinds = [e["event"] for e in events]
        self.assertEqual(kinds.count("model_called"), 3)
        self.assertEqual(kinds.count("harness_tool_called"), 2)
        called = [e for e in events if e["event"] == "tool_called"]
        self.assertEqual([e["tool"] for e in called], ["search", "open"])
        self.assertTrue(all(e["trace_id"] and e["stages"] is not None for e in called))
        self.assertEqual({d["kind"] for d in bundle.decisions()} >= {"route", "candidates", "fused", "page", "cap"}, True)
        self.assertEqual(row["score"], 1.0)
        self.assertEqual(issues.find(bundle), [])

        again = replay.replay_model(bundle)
        self.assertEqual(again["status"], "reproduced")
        self.assertTrue(again["answer_identical"])
        self.assertEqual(again["score"], 1.0)
        tools = replay.replay_tools(bundle)
        self.assertEqual((tools["different"], tools["identical"]), (0, 2))
        retrieval = replay.replay_retrieval([bundle])
        self.assertEqual(retrieval["summary"]["recorded"], retrieval["summary"]["replayed"])
        self.assertEqual(retrieval["summary"]["replayed"]["gold_recall"], 1.0)

    def test_a_change_in_what_the_model_sees_is_reported_as_a_divergence(self):
        out, row = self._run([[tool(1, "cerag_search", query="divide")], ANSWER])
        bundle = Bundle(row["bundle"])
        # The repository changes under the recorded run: the search result is no longer what the model saw.
        workspace = Path(bundle.manifest()["workspace"])
        (workspace / "calc.py").write_text((workspace / "calc.py").read_text().replace("def divide", "def split"))
        import subprocess
        from cerag_eval.adapters import cerag_home
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t.invalid", "commit", "-qam", "rename"],
                       cwd=workspace, check=True)
        marker = cerag_home(workspace) / "indexed"
        for m in marker.glob("*.done"):
            m.unlink()
        report = replay.replay_model(bundle)
        self.assertEqual(report["status"], "diverged")
        self.assertEqual(report["turn"], 1)
        self.assertEqual(report["kind"], "tool_result_changed")
        self.assertEqual(report["tool"], "cerag_search")
        self.assertEqual(replay.replay_tools(bundle)["different"], 1)

    def test_seeded_secrets_never_reach_a_bundle(self):
        secret = "AKIAIOSFODNN7EXAMPLE"
        key = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        (self.repo / "settings.py").write_text(f'AWS_ACCESS_KEY_ID = "{secret}"\nAWS_SECRET_ACCESS_KEY = "{key}"\n')
        import subprocess
        subprocess.run(["git", "add", "-A"], cwd=self.repo, check=True)
        subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t.invalid", "commit", "-qm", "settings"],
                       cwd=self.repo, check=True)
        head = subprocess.run(["git", "rev-parse", "HEAD"], cwd=self.repo, capture_output=True, text=True).stdout.strip()
        self.task = TaskRecord.from_dict(t1_task(self.repo, head))
        out, row = self._run([[tool(1, "cerag_search", query="AWS_SECRET_ACCESS_KEY")],
                              [tool(2, "cerag_open", target="settings.py")], ANSWER])
        bundle = Path(row["bundle"])
        opened = [e for e in Bundle(bundle).events() if e["event"] == "harness_tool_called"]
        self.assertEqual(len(opened), 2)
        for f in bundle.rglob("*"):
            if f.is_file():
                text = f.read_text(errors="replace")
                self.assertNotIn(secret, text, f)
                self.assertNotIn(key, text, f)


if __name__ == "__main__":
    unittest.main()
