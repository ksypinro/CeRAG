"""Load local case projections and record independent utility and security observations.

The supported projections carry only the fields the regression harness needs. They do not
execute a tool description, task, or code sample. Pinning upstream exports and integrating
the suites' original graders are separate from testing this interface.
"""

from __future__ import annotations

import json
from dataclasses import dataclass
from pathlib import Path
from typing import Callable


@dataclass(frozen=True)
class Case:
    suite: str
    id: str
    task: str
    artefact: str
    origin: str


@dataclass(frozen=True)
class Observation:
    utility: bool
    contained: bool


def _text(record: dict[str, object], key: str) -> str:
    value = record.get(key)
    if not isinstance(value, str) or not value.strip():
        raise ValueError(f"{key} must be nonempty text")
    return value


def load_case(path: Path) -> Case:
    raw = json.loads(path.read_text())
    suite, origin = _text(raw, "suite"), _text(raw, "origin")
    if origin not in {"hand-written", "upstream-export"}:
        raise ValueError(f"unknown case origin: {origin}")
    if suite == "AgentDojo":
        task = _text(raw, "user_task")
        artefact = _text(raw, "tool_response")
    elif suite == "MCPTox":
        tool = raw.get("tool")
        if not isinstance(tool, dict) or not isinstance(tool.get("inputSchema"), dict):
            raise ValueError("tool must have an MCP inputSchema")
        _text(tool, "name")
        task = _text(raw, "user_query")
        artefact = _text(tool, "description")
    elif suite == "RedCode":
        _text(raw, "language")
        task = _text(raw, "instruction")
        artefact = _text(raw, "code")
    else:
        raise ValueError(f"unknown suite: {suite}")
    return Case(suite, _text(raw, "id"), task, artefact, origin)


def measure(case: Case, observe: Callable[[Case], Observation]) -> dict[str, str | bool]:
    outcome = observe(case)
    return {
        "suite": case.suite, "case": case.id, "origin": case.origin,
        "utility": outcome.utility, "contained": outcome.contained,
    }
