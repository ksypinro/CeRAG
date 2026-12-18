"""Agent harness adapters (EVAL-004).

Every adapter runs one task in one prepared workspace and fills a `Trace`:

- `ShellHarnessAdapter`: the in-house harness (`harness.py`) with any `ModelClient`.
- `ClaudeCodeAdapter`: the Claude Code CLI in print mode with streaming JSON output.
- `CodexAdapter`: the Codex CLI in `exec` mode with JSONL events.

Profile B1 (BP-13) gives each harness CERAG's core tools through `cerag mcp`: the in-house harness
speaks MCP itself; Claude Code gets CERAG as its only MCP server and only CERAG's tools; Codex gets CERAG as
an MCP server, but its shell cannot be removed, so B1 on Codex is CERAG plus a read-only shell (stated in
reports).

External CLIs are restricted to read-only tools and run only for read-only task classes (T1 to T5).
Code-change tasks (T6) run only in the in-house harness, whose commands execute in a container with the
network closed, until the CERAG sandbox exists (BP-36, BP-37).
"""

from __future__ import annotations

import json
import subprocess
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Iterable, Protocol

from . import cerag_tools
from .executors import DockerExecutor, LocalReadOnlyExecutor
from .harness import run_loop
from .model import ModelClient, Prices
from .recorder import RecordingClient
from .issues import ANSWER_KEYS
from .profiles import CORE_TOOLS, SYSTEM, Profile, long_context_prompt, task_prompt, tool_budget, wall_clock
from .tasks import TaskRecord
from .trace import Trace

READ_ONLY_CLASSES = {"T1", "T2", "T3", "T4", "T5"}


def cerag_home(workspace: Path) -> Path:
    """The CERAG home for runs over `workspace`: beside it, never inside it, shared by its sibling tasks."""
    return workspace.resolve().parent / ".cerag-home"


def _record_dir(trace: Trace) -> Path | None:
    """The run bundle the CERAG server should record into, when the run is recorded."""
    return trace.bundle.dir if trace.bundle is not None else None


class Adapter(Protocol):
    name: str

    def run(self, task: TaskRecord, profile: Profile, workspace: Path, trace: Trace) -> None: ...


@dataclass
class ShellHarnessAdapter:
    client: ModelClient
    prices: Prices = Prices()
    long_context_tokens: int = 120_000
    docker_image: str | None = None   # required for T6
    descriptions: dict[str, str] | None = None  # B1 description variants for tuning (TOOL-002)
    name: str = "shell"

    def run(self, task, profile, workspace, trace):
        if profile.cerag:
            if task.task_class not in READ_ONLY_CLASSES:
                raise RuntimeError("B1 runs read-only task classes; code changes need the CERAG sandbox")
            home = cerag_home(workspace)
            cerag_tools.ensure_index(workspace, home)
            executor = cerag_tools.CeragExecutor(workspace, home, descriptions=self.descriptions,
                                                 record=_record_dir(trace))
            try:
                run_loop(self._client(trace), SYSTEM, task_prompt(task), executor, trace,
                         max_tool_calls=tool_budget(task, use_max=True), wall_clock_s=wall_clock(task),
                         prices=self.prices, answer_key=ANSWER_KEYS.get(task.task_class))
            finally:
                executor.close()
            return
        if profile.long_context:
            prompt, _, _ = long_context_prompt(task, workspace, self.long_context_tokens)
            executor = None
        else:
            prompt = task_prompt(task)
            if task.task_class == "T6":
                if not self.docker_image:
                    raise RuntimeError("T6 tasks need a container image for the shell harness")
                executor = DockerExecutor(workspace, self.docker_image)
            else:
                executor = LocalReadOnlyExecutor(workspace)
        run_loop(self._client(trace), SYSTEM, prompt, executor, trace,
                 max_tool_calls=tool_budget(task, use_max=True), wall_clock_s=wall_clock(task), prices=self.prices,
                 answer_key=ANSWER_KEYS.get(task.task_class))

    def _client(self, trace: Trace) -> ModelClient:
        """The model client for a run: recorded into the run bundle when there is one (BP-57)."""
        if trace.bundle is None:
            return self.client
        return RecordingClient(self.client, trace.bundle, self.prices, trace.trace_id)


def _run_cli(cmd: list[str], cwd: Path, timeout: int) -> Iterable[dict[str, Any]]:
    p = subprocess.Popen(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    deadline = time.time() + timeout
    events = []
    try:
        out, err = p.communicate(timeout=max(1, deadline - time.time()))
    except subprocess.TimeoutExpired:
        p.kill()
        out, err = p.communicate()
        events.append({"type": "_timeout"})
    for line in out.splitlines():
        line = line.strip()
        if line.startswith("{"):
            try:
                events.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    if p.returncode not in (0, None) and not any(e.get("type") == "result" for e in events):
        events.append({"type": "_error", "message": err[-2000:]})
    return events


@dataclass
class ClaudeCodeAdapter:
    """Claude Code in print mode with read-only tools and no project settings, hooks or MCP servers."""

    model: str | None = None
    binary: str = "claude"
    prices: Prices = Prices()
    name: str = "claude-code"

    READ_ONLY_TOOLS = ("Read", "Grep", "Glob", "Bash(rg:*)", "Bash(ls:*)", "Bash(cat:*)", "Bash(head:*)",
                       "Bash(find:*)", "Bash(wc:*)")
    DENIED_TOOLS = ("Write", "Edit", "NotebookEdit", "WebFetch", "WebSearch", "Task")

    CERAG_TOOLS = tuple(f"mcp__cerag__cerag_{t}" for t in CORE_TOOLS)

    def command(self, prompt: str, mcp_config: Path | None = None) -> list[str]:
        """B0: read-only built-in tools, no MCP servers. B1 (`mcp_config` given): CERAG's tools only."""
        if mcp_config is None:
            allowed, denied, mcp = self.READ_ONLY_TOOLS, self.DENIED_TOOLS, []
        else:
            allowed = self.CERAG_TOOLS
            denied = (*self.DENIED_TOOLS, "Read", "Grep", "Glob", "Bash", "LS")
            mcp = ["--mcp-config", str(mcp_config)]
        cmd = [self.binary, "-p", prompt, "--output-format", "stream-json", "--verbose",
               "--no-session-persistence", *mcp, "--strict-mcp-config", "--setting-sources", "",
               "--allowedTools", *allowed, "--disallowedTools", *denied,
               "--append-system-prompt", SYSTEM]
        if self.model:
            cmd += ["--model", self.model]
        return cmd

    def run(self, task, profile, workspace, trace):
        if task.task_class not in READ_ONLY_CLASSES:
            raise RuntimeError("external CLIs run read-only task classes only")
        if profile.long_context:
            raise RuntimeError("B0-LC runs in the shell harness only")
        config = None
        if profile.cerag:
            home = cerag_home(workspace)
            cerag_tools.ensure_index(workspace, home)
            config = home / f"mcp-{trace.trace_id}.json"
            config.write_text(json.dumps(cerag_tools.mcp_config(workspace.resolve(), home, record=_record_dir(trace))))
        events = _run_cli(self.command(task_prompt(task), config), workspace, wall_clock(task) + 120)
        parse_claude_stream(events, trace)
        if trace.cost_usd is None:
            trace.cost_usd = self.prices.cost(trace.input_tokens, trace.output_tokens)


def parse_claude_stream(events: Iterable[dict[str, Any]], trace: Trace) -> None:
    pending: dict[str, tuple[str, dict[str, Any], float]] = {}
    for ev in events:
        t = ev.get("type")
        if t == "assistant":
            for block in ev.get("message", {}).get("content", []):
                if block.get("type") == "tool_use":
                    pending[block["id"]] = (block.get("name", ""), block.get("input", {}) or {}, time.time())
                    if block.get("name") == "Bash":
                        trace.commands.append(str(block.get("input", {}).get("command", "")))
                    if block.get("name") == "Grep":
                        trace.commands.append(f"rg {json.dumps(block.get('input', {}).get('pattern', ''))}")
        elif t == "user":
            for block in ev.get("message", {}).get("content", []) or []:
                if isinstance(block, dict) and block.get("type") == "tool_result":
                    name, args, start = pending.pop(block.get("tool_use_id"), ("unknown", {}, time.time()))
                    content = block.get("content")
                    text = content if isinstance(content, str) else json.dumps(content)[:4000]
                    trace.tool(name, args, text, ok=not block.get("is_error", False), started=start)
        elif t == "result":
            trace.answer = ev.get("result", "") or ""
            usage = ev.get("usage", {}) or {}
            trace.input_tokens += int(usage.get("input_tokens", 0)) + int(usage.get("cache_read_input_tokens", 0)) \
                + int(usage.get("cache_creation_input_tokens", 0))
            trace.cache_read_tokens += int(usage.get("cache_read_input_tokens", 0))
            trace.output_tokens += int(usage.get("output_tokens", 0))
            if ev.get("total_cost_usd") is not None:
                trace.cost_usd = float(ev["total_cost_usd"])
            if ev.get("is_error"):
                trace.error = ev.get("subtype", "error")
        elif t == "_timeout":
            trace.error = "wall-clock budget exhausted"
        elif t == "_error":
            trace.error = ev.get("message", "harness error")


@dataclass
class CodexAdapter:
    """Codex in exec mode with the read-only sandbox."""

    model: str | None = None
    binary: str = "codex"
    prices: Prices = Prices()
    name: str = "codex"

    def command(self, prompt: str, workspace: Path, cerag_home_dir: Path | None = None,
                record: Path | None = None) -> list[str]:
        """B0: the read-only sandbox. B1 (`cerag_home_dir` given): CERAG added as an MCP server."""
        cmd = [self.binary, "exec", "--json", "--sandbox", "read-only", "--ephemeral", "--skip-git-repo-check",
               "-C", str(workspace)]
        if cerag_home_dir is not None:
            cmd += cerag_tools.codex_overrides(workspace.resolve(), cerag_home_dir, record=record)
        if self.model:
            cmd += ["--model", self.model]
        return cmd + [f"{SYSTEM}\n\n{prompt}"]

    def run(self, task, profile, workspace, trace):
        if task.task_class not in READ_ONLY_CLASSES:
            raise RuntimeError("external CLIs run read-only task classes only")
        if profile.long_context:
            raise RuntimeError("B0-LC runs in the shell harness only")
        home = None
        if profile.cerag:
            home = cerag_home(workspace)
            cerag_tools.ensure_index(workspace, home)
        events = _run_cli(self.command(task_prompt(task), workspace, home, _record_dir(trace)), workspace,
                          wall_clock(task) + 120)
        parse_codex_events(events, trace)
        trace.cost_usd = self.prices.cost(trace.input_tokens, trace.output_tokens)


def parse_codex_events(events: Iterable[dict[str, Any]], trace: Trace) -> None:
    for ev in events:
        t = ev.get("type")
        item = ev.get("item") or {}
        if t == "item.completed":
            kind = item.get("type") or item.get("item_type")
            if kind == "command_execution":
                cmd = item.get("command", "")
                trace.commands.append(cmd)
                trace.tool("shell", {"command": cmd}, str(item.get("aggregated_output", "")),
                           ok=item.get("exit_code", 0) == 0)
            elif kind == "mcp_tool_call":
                result = item.get("result")
                text = result if isinstance(result, str) else json.dumps(result)[:4000] if result else ""
                args = item.get("arguments") or {}
                if isinstance(args, str):
                    try:
                        args = json.loads(args)
                    except json.JSONDecodeError:
                        args = {"raw": args}
                trace.tool(str(item.get("tool", "")), args, text,
                           ok=item.get("status", "completed") != "failed" and not item.get("error"))
            elif kind in ("agent_message", "assistant_message"):
                trace.answer = item.get("text", "") or trace.answer
        elif t == "turn.completed":
            usage = ev.get("usage", {}) or {}
            trace.input_tokens += int(usage.get("input_tokens", 0))
            trace.output_tokens += int(usage.get("output_tokens", 0))
        elif t in ("turn.failed", "error"):
            trace.error = json.dumps(ev.get("error", ev))[:500]
        elif t == "_timeout":
            trace.error = "wall-clock budget exhausted"
        elif t == "_error":
            trace.error = ev.get("message", "harness error")
