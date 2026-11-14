"""Profile B1 (BP-13): CERAG's tools through `cerag mcp`, end to end with the real binary.

Needs the `cerag` binary: `CERAG_BIN`, `target/debug/cerag` or `cerag` on the PATH. Skipped otherwise.
"""

import json
import os
import shutil
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from cerag_eval import cerag_tools
from cerag_eval.adapters import ClaudeCodeAdapter, CodexAdapter, ShellHarnessAdapter, parse_claude_stream, parse_codex_events
from cerag_eval.grading import explored_files
from cerag_eval.model import ScriptedClient
from cerag_eval.runner import RunSpec, run
from cerag_eval.tasks import TaskRecord, read_jsonl
from cerag_eval.trace import Trace

from helpers import make_repo, t1_task

ROOT = Path(__file__).resolve().parents[2]


def find_binary() -> str | None:
    for c in (os.environ.get("CERAG_BIN"), str(ROOT / "target/debug/cerag"), shutil.which("cerag")):
        if c and Path(c).is_file():
            return c
    return None


BIN = find_binary()


def tool(i, name, **inp):
    return {"type": "tool_use", "id": f"t{i}", "name": name, "input": inp}


class TargetsAndNames(unittest.TestCase):
    def test_open_targets_name_files(self):
        self.assertEqual(cerag_tools.target_path("src/a.py"), "src/a.py")
        self.assertEqual(cerag_tools.target_path("src/a.py:4-9"), "src/a.py")
        self.assertEqual(cerag_tools.target_path("src/a.py:4-9@4f2a9c1"), "src/a.py")
        self.assertEqual(cerag_tools.target_path("src/a.py#Server.handle"), "src/a.py")
        self.assertEqual(cerag_tools.operation("mcp__cerag__cerag_open"), "open")
        self.assertEqual(cerag_tools.operation("cerag_search"), "search")

    def test_cerag_open_counts_as_exploring_a_file(self):
        repo, base, _ = make_repo()
        t = Trace("t", "B1", "shell", 0)
        t.tool("cerag_open", {"target": "calc.py:8-10"}, "▸ [R2] calc.py:8-10")
        t.tool("mcp__cerag__cerag_open", {"target": "README.md#x"}, "")
        t.tool("cerag_search", {"query": "divide"}, "▸ [R2] calc.py:8-10")
        self.assertEqual(explored_files(t, repo), {"calc.py", "README.md"})

    @mock.patch.dict(os.environ, {"CERAG_BIN": "/opt/bin/cerag"})
    def test_external_harnesses_are_configured_with_cerag_only(self):
        # Only builds command lines, so any binary path will do.
        home = Path("/h")
        cmd = ClaudeCodeAdapter().command("q", Path("/h/mcp.json"))
        allowed = cmd[cmd.index("--allowedTools") + 1:cmd.index("--disallowedTools")]
        self.assertTrue(allowed and all(a.startswith("mcp__cerag__cerag_") for a in allowed), allowed)
        self.assertIn("Read", cmd[cmd.index("--disallowedTools"):])
        self.assertIn("--mcp-config", cmd)
        b0 = ClaudeCodeAdapter().command("q")
        self.assertNotIn("--mcp-config", b0)
        codex = CodexAdapter().command("q", Path("/ws"), home)
        self.assertTrue(any(c.startswith("mcp_servers.cerag.command=") for c in codex))
        self.assertTrue(any('CERAG_HOME = "/h"' in c for c in codex), codex)
        self.assertIn('"/opt/bin/cerag"', " ".join(codex))

    def test_a_relative_binary_path_becomes_absolute(self):
        with mock.patch.dict(os.environ, {"CERAG_BIN": "target/debug/cerag"}):
            self.assertEqual(cerag_tools.binary(), str(Path.cwd() / "target/debug/cerag"))

    def test_mcp_tool_calls_are_traced_from_both_clis(self):
        t = Trace("t", "B1", "claude-code", 0)
        parse_claude_stream([
            {"type": "assistant", "message": {"content": [
                {"type": "tool_use", "id": "a", "name": "mcp__cerag__cerag_open", "input": {"target": "calc.py"}}]}},
            {"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": "a", "content": "x"}]}},
            {"type": "result", "result": "done", "usage": {"input_tokens": 5, "output_tokens": 1}},
        ], t)
        self.assertEqual([e.name for e in t.events], ["mcp__cerag__cerag_open"])
        c = Trace("t", "B1", "codex", 0)
        parse_codex_events([
            {"type": "item.completed", "item": {"type": "mcp_tool_call", "server": "cerag", "tool": "cerag_open",
                                                "arguments": {"target": "calc.py:1-3"}, "status": "completed",
                                                "result": {"content": [{"type": "text", "text": "▸"}]}}},
            {"type": "item.completed", "item": {"type": "agent_message", "text": "answer"}},
        ], c)
        self.assertEqual(c.events[0].name, "cerag_open")
        self.assertEqual(c.events[0].paths_read(), ["calc.py"])
        self.assertEqual(c.answer, "answer")


@unittest.skipUnless(BIN, "needs the cerag binary (cargo build -p cerag-cli, or CERAG_BIN)")
class B1EndToEnd(unittest.TestCase):
    def test_b1_runs_are_indexed_served_over_mcp_graded_and_traced(self):
        os.environ["CERAG_BIN"] = BIN
        repo, base, _ = make_repo()
        task = TaskRecord.from_dict(t1_task(repo, base))
        client = ScriptedClient([
            [tool(1, "cerag_search", query="divide")],
            [tool(2, "cerag_open", target="calc.py:8-10")],
            '{"locations": ["calc.py:8-10"]}',
        ])
        with tempfile.TemporaryDirectory() as d:
            out = Path(d) / "run"
            results = run(RunSpec(tasks=[task], profiles=["B1"], adapters={"shell": ShellHarnessAdapter(client)},
                                  seeds=1, out_dir=out, cache=Path(d) / "cache"))
            row = next(iter(read_jsonl(results)))
            self.assertIsNone(row["error"], row)
            self.assertEqual(row["score"], 1.0)
            self.assertEqual(row["tool_calls"], 2)
            self.assertEqual(row["context"]["explored_precision"], 1.0)
            # The model saw CERAG's eight core tools, and their results.
            tools = client.calls[0]["tools"]
            self.assertEqual([t["name"] for t in tools],
                             [f"cerag_{n}" for n in ("repo_map", "tree", "search", "outline", "open", "symbol",
                                                     "references", "history")])
            first_result = client.calls[1]["messages"][-1]["content"][0]["content"]
            self.assertIn("calc.py:", first_result)
            self.assertIn("▸", first_result)
            opened = client.calls[2]["messages"][-1]["content"][0]["content"]
            self.assertIn("return a // b", opened)
            # The index lives beside the workspaces, never inside one.
            self.assertTrue((out / "workspaces" / "shared" / ".cerag-home" / "index").is_dir())
            self.assertFalse((out / "workspaces" / "shared" / task.id / ".cerag-home").exists())
            spans = json.loads(Path(row["trace"]).read_text())["spans"]
            self.assertEqual([s["attributes"].get("gen_ai.tool.name") for s in spans[1:]], ["cerag_search", "cerag_open"])

    def test_description_variants_replace_descriptions(self):
        repo, _, _ = make_repo()
        with tempfile.TemporaryDirectory() as d:
            home = Path(d) / "home"
            cerag_tools.ensure_index(repo, home, BIN)
            ex = cerag_tools.CeragExecutor(repo, home, BIN, descriptions={"search": "VARIANT"})
            try:
                defs = {t["name"]: t["description"] for t in ex.tool_defs()}
                self.assertEqual(defs["cerag_search"], "VARIANT")
                self.assertNotEqual(defs["cerag_open"], "VARIANT")
                text, ok = ex.dispatch("cerag_open", {"target": "calk.py"})
                self.assertFalse(ok)
                self.assertIn("calc.py", text, "near matches for an unknown path")
            finally:
                ex.close()


if __name__ == "__main__":
    unittest.main()
