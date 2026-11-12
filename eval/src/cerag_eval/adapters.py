"""Agent harness adapters (EVAL-004).

Every adapter runs one task in one prepared workspace and fills a `Trace`:

- `ShellHarnessAdapter`: the in-house harness (`harness.py`) with any `ModelClient`.
- `ClaudeCodeAdapter`: the Claude Code CLI in print mode with streaming JSON output.
- `CodexAdapter`: the Codex CLI in `exec` mode with JSONL events.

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

from .executors import DockerExecutor, LocalReadOnlyExecutor
from .harness import run_loop
from .model import ModelClient, Prices
from .profiles import SYSTEM, Profile, long_context_prompt, task_prompt, tool_budget, wall_clock
from .tasks import TaskRecord
from .trace import Trace

READ_ONLY_CLASSES = {"T1", "T2", "T3", "T4", "T5"}


class Adapter(Protocol):
    name: str

    def run(self, task: TaskRecord, profile: Profile, workspace: Path, trace: Trace) -> None: ...


@dataclass
class ShellHarnessAdapter:
    client: ModelClient
    prices: Prices = Prices()
    long_context_tokens: int = 120_000
    docker_image: str | None = None   # required for T6
    name: str = "shell"

    def run(self, task, profile, workspace, trace):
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
        run_loop(self.client, SYSTEM, prompt, executor, trace, max_tool_calls=tool_budget(task, use_max=True),
                 wall_clock_s=wall_clock(task), prices=self.prices)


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

    def command(self, prompt: str) -> list[str]:
        cmd = [self.binary, "-p", prompt, "--output-format", "stream-json", "--verbose",
               "--no-session-persistence", "--strict-mcp-config", "--setting-sources", "",
               "--allowedTools", *self.READ_ONLY_TOOLS, "--disallowedTools", *self.DENIED_TOOLS,
               "--append-system-prompt", SYSTEM]
        if self.model:
            cmd += ["--model", self.model]
        return cmd

    def run(self, task, profile, workspace, trace):
        if task.task_class not in READ_ONLY_CLASSES:
            raise RuntimeError("external CLIs run read-only task classes only")
        if profile.long_context:
            raise RuntimeError("B0-LC runs in the shell harness only")
        events = _run_cli(self.command(task_prompt(task)), workspace, wall_clock(task) + 120)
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

    def command(self, prompt: str, workspace: Path) -> list[str]:
        cmd = [self.binary, "exec", "--json", "--sandbox", "read-only", "--ephemeral", "--skip-git-repo-check",
               "-C", str(workspace)]
        if self.model:
            cmd += ["--model", self.model]
        return cmd + [f"{SYSTEM}\n\n{prompt}"]

    def run(self, task, profile, workspace, trace):
        if task.task_class not in READ_ONLY_CLASSES:
            raise RuntimeError("external CLIs run read-only task classes only")
        if profile.long_context:
            raise RuntimeError("B0-LC runs in the shell harness only")
        events = _run_cli(self.command(task_prompt(task), workspace), workspace, wall_clock(task) + 120)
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
