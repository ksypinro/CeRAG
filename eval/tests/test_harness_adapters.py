import json
import os
import stat
import tempfile
import unittest
from pathlib import Path

from cerag_eval.adapters import ClaudeCodeAdapter, CodexAdapter, ShellHarnessAdapter, parse_codex_events
from cerag_eval.executors import LocalReadOnlyExecutor, ToolError
from cerag_eval.model import Prices, ScriptedClient
from cerag_eval.profiles import PROFILES
from cerag_eval.tasks import TaskRecord
from cerag_eval.trace import Trace
from cerag_eval.workspace import mirror, snapshot

from helpers import make_repo, t1_task


def tool(i, name, **inp):
    return {"type": "tool_use", "id": f"t{i}", "name": name, "input": inp}


class ExecutorTests(unittest.TestCase):
    def test_read_only_and_confined(self):
        with tempfile.TemporaryDirectory() as d:
            Path(d, "a.py").write_text("x = 1\ny = 2\n")
            ex = LocalReadOnlyExecutor(Path(d))
            self.assertIn("2\ty = 2", ex.read_file("a.py"))
            self.assertIn("a.py:1:x = 1", ex.search("x ="))
            for call in (lambda: ex.read_file("../../etc/passwd"), lambda: ex.write_file("a.py", ""),
                         lambda: ex.run("ls")):
                with self.assertRaises(ToolError):
                    call()


class ShellHarnessTests(unittest.TestCase):
    def setUp(self):
        repo, base, _ = make_repo()
        self.task = TaskRecord.from_dict(t1_task(repo, base))
        self.ws = snapshot(mirror(str(repo), Path(tempfile.mkdtemp())), base, Path(tempfile.mkdtemp()) / "ws")

    def test_tool_loop_records_trace_and_cost(self):
        client = ScriptedClient([
            [tool(1, "search", pattern="def divide")],
            [tool(2, "read_file", path="calc.py", start_line=1, end_line=20)],
            'It is integer division.\n{"locations": ["calc.py:8-10"]}',
        ])
        trace = Trace("t", "B0", "shell", 0)
        ShellHarnessAdapter(client, prices=Prices(3.0, 15.0)).run(self.task, PROFILES["B0"], self.ws, trace)
        self.assertEqual([e.name for e in trace.events], ["search", "read_file"])
        self.assertEqual(trace.paths_read(), ["calc.py"])
        self.assertIn("calc.py:8-10", trace.answer)
        self.assertAlmostEqual(trace.cost_usd, (300 * 3 + 60 * 15) / 1e6)
        self.assertNotIn("write_file", [t["name"] for t in client.calls[0]["tools"]])

    def test_tool_budget_is_enforced(self):
        client = ScriptedClient([[tool(i, "list_files")] for i in range(20)] + ['{"locations": []}'])
        trace = Trace("t", "B0", "shell", 0)
        ShellHarnessAdapter(client).run(self.task, PROFILES["B0"], self.ws, trace)
        ok = [e for e in trace.events if e.ok]
        self.assertEqual(len(ok), 10, "T1 maximum is 10 tool calls")
        self.assertTrue(any("budget exhausted" in e.result_excerpt for e in trace.events))

    def test_long_context_profile_has_no_tools(self):
        client = ScriptedClient(['{"locations": ["calc.py:8-10"]}'])
        trace = Trace("t", "B0-LC", "shell", 0)
        ShellHarnessAdapter(client).run(self.task, PROFILES["B0-LC"], self.ws, trace)
        self.assertIsNone(client.calls[0]["tools"])
        self.assertIn("=== calc.py ===", client.calls[0]["messages"][0]["content"])


def fake_cli(lines):
    d = Path(tempfile.mkdtemp())
    script = d / "fake"
    payload = "\n".join(json.dumps(x) for x in lines)
    script.write_text(f"#!/bin/sh\ncat <<'EOF'\n{payload}\nEOF\n")
    script.chmod(script.stat().st_mode | stat.S_IEXEC)
    return str(script)


class CliAdapterTests(unittest.TestCase):
    def setUp(self):
        repo, base, _ = make_repo()
        self.task = TaskRecord.from_dict(t1_task(repo, base))
        self.ws = Path(tempfile.mkdtemp())

    def test_claude_code_stream(self):
        stream = [
            {"type": "system", "subtype": "init"},
            {"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "a", "name": "Grep", "input": {"pattern": "divide"}}]}},
            {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a", "content": "calc.py:8"}]}},
            {"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "b", "name": "Read", "input": {"file_path": f"{self.ws}/calc.py"}}]}},
            {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "b", "content": "..."}]}},
            {"type": "result", "subtype": "success", "result": '{"locations": ["calc.py:8-10"]}',
             "usage": {"input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 5}, "total_cost_usd": 0.01},
        ]
        a = ClaudeCodeAdapter(binary=fake_cli(stream))
        cmd = a.command("p")
        self.assertIn("--disallowedTools", cmd)
        self.assertNotIn("Edit", cmd[cmd.index("--allowedTools"):cmd.index("--disallowedTools")])
        trace = Trace("t", "B0", "claude-code", 0)
        a.run(self.task, PROFILES["B0"], self.ws, trace)
        self.assertEqual([e.name for e in trace.events], ["Grep", "Read"])
        self.assertEqual((trace.input_tokens, trace.output_tokens, trace.cost_usd), (100, 5, 0.01))
        self.assertIn("calc.py:8-10", trace.answer)

    def test_codex_events(self):
        events = [
            {"type": "thread.started"},
            {"type": "item.completed", "item": {"type": "command_execution", "command": "rg -n divide",
                                                "aggregated_output": "calc.py:8", "exit_code": 0}},
            {"type": "item.completed", "item": {"type": "agent_message", "text": '{"locations": ["calc.py:8-10"]}'}},
            {"type": "turn.completed", "usage": {"input_tokens": 50, "output_tokens": 7}},
        ]
        a = CodexAdapter(binary=fake_cli(events))
        self.assertEqual(a.command("p", self.ws)[1:5], ["exec", "--json", "--sandbox", "read-only"])
        trace = Trace("t", "B0", "codex", 0)
        a.run(self.task, PROFILES["B0"], self.ws, trace)
        self.assertEqual(trace.commands, ["rg -n divide"])
        self.assertEqual((trace.input_tokens, trace.output_tokens), (50, 7))
        self.assertIn("calc.py:8-10", trace.answer)

    def test_external_clis_refuse_code_change_tasks(self):
        t6 = TaskRecord.from_dict({**t1_task(Path("/x"), "a" * 40), "class": "T6",
                                   "tests": {"fail_to_pass": ["x"]}, "environment": {"image": "i", "test": "t"}})
        for a in (ClaudeCodeAdapter(binary="true"), CodexAdapter(binary="true")):
            with self.assertRaises(RuntimeError):
                a.run(t6, PROFILES["B0"], self.ws, Trace("t", "B0", a.name, 0))


if __name__ == "__main__":
    unittest.main()
