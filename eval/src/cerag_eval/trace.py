"""Run traces (EVAL-001).

A trace records every tool call an agent made, with its arguments and a bounded excerpt of the result,
plus model usage. Traces are written as JSON objects shaped like OpenTelemetry spans, so they can be
loaded into the same tooling as product traces (BP-05).
"""

from __future__ import annotations

import json
import time
import uuid
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any

RESULT_EXCERPT = 2000


@dataclass
class ToolEvent:
    name: str
    args: dict[str, Any]
    result_excerpt: str = ""
    ok: bool = True
    started: float = field(default_factory=time.time)
    duration_s: float = 0.0

    def paths_read(self) -> list[str]:
        """Repository paths this call read, when the tool reveals them."""
        a = self.args
        op = self.name.rsplit("__", 1)[-1].removeprefix("cerag_")
        if op == "open" and isinstance(a.get("target"), str) and self.ok:
            # CERAG `open` (profile B1): `path`, `path:A-B`, a citation `path:A-B@sha`, or `path#Symbol`.
            from .cerag_tools import target_path
            return [target_path(a["target"])]
        for key in ("path", "file_path", "file"):
            if isinstance(a.get(key), str) and self.name.lower() in ("read", "read_file", "open", "view"):
                return [a[key]]
        return []


@dataclass
class Trace:
    task_id: str
    profile: str
    harness: str
    seed: int
    trace_id: str = field(default_factory=lambda: uuid.uuid4().hex)
    events: list[ToolEvent] = field(default_factory=list)
    commands: list[str] = field(default_factory=list)
    input_tokens: int = 0
    output_tokens: int = 0
    cache_read_tokens: int = 0         # of input_tokens, served from a prompt cache (NFR-094)
    tool_definition_tokens: int = 0    # tool definitions sent with every model call (NFR-095)
    tool_result_chars: int = 0         # what tools returned to the model (NFR-095)
    cost_usd: float | None = None
    started: float = field(default_factory=time.time)
    finished: float | None = None
    answer: str = ""
    error: str | None = None
    bundle: Any = None  # the run bundle (`recorder.Bundle`) when the run is recorded (BP-57)

    def tool(self, name: str, args: dict[str, Any], result: str, ok: bool = True, started: float | None = None):
        start = started or time.time()
        self.tool_result_chars += len(result)
        self.events.append(ToolEvent(name=name, args=args, result_excerpt=result[:RESULT_EXCERPT], ok=ok,
                                     started=start, duration_s=time.time() - start))
        if self.bundle is not None:
            self.bundle.harness_tool(name, args, result, ok, time.time() - start, self.trace_id)

    @property
    def wall_s(self) -> float:
        return (self.finished or time.time()) - self.started

    def paths_read(self) -> list[str]:
        out: list[str] = []
        for e in self.events:
            out.extend(e.paths_read())
        return out

    def to_spans(self) -> list[dict[str, Any]]:
        root = uuid.uuid4().hex[:16]
        spans = [{
            "trace_id": self.trace_id, "span_id": root, "parent_span_id": None, "name": "invoke_agent",
            "start_time": self.started, "end_time": self.finished,
            "attributes": {"cerag.task_id": self.task_id, "cerag.profile": self.profile,
                           "cerag.harness": self.harness, "cerag.seed": self.seed,
                           "gen_ai.usage.input_tokens": self.input_tokens,
                           "gen_ai.usage.output_tokens": self.output_tokens,
                           "cerag.cost_usd": self.cost_usd, "cerag.error": self.error,
                           "cerag.answer_excerpt": self.answer[:RESULT_EXCERPT]},
        }]
        for e in self.events:
            spans.append({
                "trace_id": self.trace_id, "span_id": uuid.uuid4().hex[:16], "parent_span_id": root,
                "name": "execute_tool", "start_time": e.started, "end_time": e.started + e.duration_s,
                "attributes": {"gen_ai.tool.name": e.name, "cerag.tool.args": e.args, "cerag.tool.ok": e.ok,
                               "cerag.tool.result_excerpt": e.result_excerpt},
            })
        return spans

    def write(self, directory: Path) -> Path:
        directory.mkdir(parents=True, exist_ok=True)
        path = directory / f"{self.task_id}.{self.profile}.{self.harness}.s{self.seed}.json"
        path.write_text(json.dumps({"spans": self.to_spans(), "commands": self.commands}, indent=1, default=str))
        return path
