"""The minimal in-house harness: a model, a tool loop, and shell-style tools.

It exists so that one harness in every evaluation is fully under our control (EVAL-004): no hidden
system prompts, no hidden tools, no hidden context. Tools run through an executor
(`executors.py`), which decides what is allowed.
"""

from __future__ import annotations

import json
import math
import time
from typing import Any

from .executors import LocalReadOnlyExecutor, ToolError  # noqa: F401  (LocalReadOnlyExecutor: the default)
from .ledger import CHARS_PER_TOKEN
from .model import ModelClient, Prices
from .trace import Trace

READ_TOOLS = [
    {"name": "list_files", "description": "List files under a directory, relative to the repository root.",
     "input_schema": {"type": "object", "properties": {"path": {"type": "string", "default": "."}}}},
    {"name": "search", "description": "Search file contents with a ripgrep regular expression. Returns path:line:text.",
     "input_schema": {"type": "object", "properties": {"pattern": {"type": "string"}, "path": {"type": "string"}},
                      "required": ["pattern"]}},
    {"name": "read_file", "description": "Read a file with line numbers. Reads at most 500 lines per call.",
     "input_schema": {"type": "object", "properties": {"path": {"type": "string"},
                                                       "start_line": {"type": "integer", "minimum": 1},
                                                       "end_line": {"type": "integer", "minimum": 1}},
                      "required": ["path"]}},
]
WRITE_TOOLS = [
    {"name": "write_file", "description": "Replace a file's entire content.",
     "input_schema": {"type": "object", "properties": {"path": {"type": "string"}, "content": {"type": "string"}},
                      "required": ["path", "content"]}},
    {"name": "run", "description": "Run a shell command in the repository inside a sandbox with no network.",
     "input_schema": {"type": "object", "properties": {"command": {"type": "string"}}, "required": ["command"]}},
]


def _call(executor: LocalReadOnlyExecutor, name: str, args: dict[str, Any]) -> str:
    if name == "list_files":
        return executor.list_files(args.get("path", "."))
    if name == "search":
        return executor.search(args["pattern"], args.get("path", "."))
    if name == "read_file":
        return executor.read_file(args["path"], int(args.get("start_line", 1)),
                                  int(args["end_line"]) if args.get("end_line") else None)
    if name == "write_file":
        return executor.write_file(args["path"], args["content"])
    if name == "run":
        return executor.run(args["command"])
    raise ToolError(f"unknown tool: {name}")


FINAL_ANSWER = ("The tool budget is used up: do not call any more tools. Give your final answer now, in the "
                "required format, from what you have found.")


FORMAT_REMINDER = ('End with the JSON object the task asks for, on its own line, with the key "{key}". Repeat '
                   "your answer in that form.")


def _has_answer_json(answer: str, key: str) -> bool:
    from .grading import final_json
    obj = final_json(answer)
    return isinstance(obj, dict) and isinstance(obj.get(key), list)


def run_loop(client: ModelClient, system: str, prompt: str, executor: Any,
             trace: Trace, max_tool_calls: int, wall_clock_s: int, prices: Prices = Prices(),
             max_turn_tokens: int = 4096, answer_key: str | None = None) -> str:
    """Runs the model until it stops calling tools, a budget runs out, or time is up. Returns its answer.

    `executor` is a shell-style executor (`executors.py`), or any object with `tool_defs()` and
    `dispatch(name, args) -> (text, ok)` such as CERAG's (`cerag_tools.CeragExecutor`, profile B1).
    """
    tools = None
    if executor is not None:
        if hasattr(executor, "tool_defs"):
            tools = executor.tool_defs()
        else:
            tools = READ_TOOLS + (WRITE_TOOLS if executor.writable else [])
    messages: list[dict[str, Any]] = [{"role": "user", "content": prompt}]
    deadline = time.time() + wall_clock_s
    calls = 0
    answer = ""
    nudged = False
    reminded = False
    while True:
        reply = client.complete(system, messages, tools=tools, max_tokens=max_turn_tokens)
        trace.input_tokens += reply.input_tokens
        trace.output_tokens += reply.output_tokens
        trace.cache_read_tokens += reply.cache_read_tokens
        # Tool definitions travel with every request (token efficiency, NFR-095).
        trace.tool_definition_tokens += math.ceil(len(json.dumps(tools or [])) / CHARS_PER_TOKEN)
        if reply.text:
            answer = reply.text
        if reply.stop_reason == "max_tokens" and not reply.tool_uses and not reply.text.strip() and not nudged:
            # The turn ran into its output cap and said nothing: a reasoning model can spend the whole turn
            # thinking. Ask once for the answer itself (BP-58, the first live failure).
            nudged = True
            if trace.bundle is not None:
                trace.bundle.event("harness", "turn_cut_off", output_tokens=reply.output_tokens)
            # An empty text block is refused by some providers, so the cut turn is stood in for.
            messages.append({"role": "assistant", "content": [{"type": "text", "text": "[cut off at the output limit]"}]})
            messages.append({"role": "user", "content": "Your last reply reached the output limit before it said "
                             "anything. Give your answer now, briefly, in the required format."})
            continue
        if not reply.tool_uses or executor is None:
            if answer_key and answer.strip() and not reminded and not _has_answer_json(answer, answer_key):
                # The answer is in prose without the JSON object the task asks for, so it could not be graded:
                # ask once for the object (BP-58: 5 live runs answered correctly and scored 0 this way).
                reminded = True
                messages.append({"role": "assistant", "content": reply.content})
                messages.append({"role": "user", "content": FORMAT_REMINDER.format(key=answer_key)})
                continue
            break
        messages.append({"role": "assistant", "content": reply.content})
        results = []
        for use in reply.tool_uses:
            calls += 1
            start = time.time()
            if calls > max_tool_calls or time.time() > deadline:
                budget = "tool-call" if calls > max_tool_calls else "wall-clock"
                content, ok = f"{budget} budget exhausted; answer now with what you have", False
            else:
                try:
                    if hasattr(executor, "dispatch"):
                        content, ok = executor.dispatch(use["name"], use.get("input", {}))
                    else:
                        content, ok = _call(executor, use["name"], use.get("input", {})), True
                except (ToolError, KeyError, ValueError, OSError, RuntimeError) as e:
                    content, ok = f"error: {e}", False
                if use["name"] == "run":
                    trace.commands.append(use.get("input", {}).get("command", ""))
                if use["name"] == "search":
                    trace.commands.append(f"rg {json.dumps(use.get('input', {}).get('pattern', ''))}")
            trace.tool(use["name"], use.get("input", {}), content, ok, started=start)
            results.append({"type": "tool_result", "tool_use_id": use["id"], "content": content,
                            **({} if ok else {"is_error": True})})
        over = calls > max_tool_calls + 2 or time.time() > deadline + 60
        if over and not answer.strip():
            # The budget is spent and nothing has been answered: one last turn asks for the answer, so the
            # run is graded on what the agent found instead of ending empty (BP-58: 14 of 90 live runs).
            results.append({"type": "text", "text": FINAL_ANSWER})
        messages.append({"role": "user", "content": results})
        if over:
            trace.error = "budget exhausted"
            if not answer.strip():
                reply = client.complete(system, messages, tools=tools, max_tokens=max_turn_tokens)
                trace.input_tokens += reply.input_tokens
                trace.output_tokens += reply.output_tokens
                trace.cache_read_tokens += reply.cache_read_tokens
                trace.tool_definition_tokens += math.ceil(len(json.dumps(tools or [])) / CHARS_PER_TOKEN)
                if reply.text.strip():
                    answer = reply.text
                    trace.error = "budget exhausted; answered on the last turn"
            break
    trace.cost_usd = prices.cost(trace.input_tokens, trace.output_tokens)
    trace.answer = answer
    return answer
