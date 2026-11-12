"""Evaluation task records (requirement.md Appendix C).

A task record describes one evaluation task: the repository and base commit it runs against, the
task text, the gold context, and the tests that grade it. Records are stored as JSON.
"""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from typing import Any

TASK_CLASSES = ("T1", "T2", "T3", "T4", "T5", "T6")
_SHA = re.compile(r"^[0-9a-f]{40}([0-9a-f]{24})?$")


class TaskRecordError(ValueError):
    """A task record is missing a field or has an invalid value."""


@dataclass(frozen=True)
class GoldLocation:
    path: str
    start_line: int
    end_line: int
    symbol: str | None = None
    verified_by_human: bool = False


@dataclass(frozen=True)
class TaskRecord:
    id: str
    task_class: str
    repo: str
    base_commit: str
    task: str
    gold_context: tuple[GoldLocation, ...] = ()
    tests: dict[str, Any] = field(default_factory=dict)
    strata: dict[str, str] = field(default_factory=dict)
    canary: str | None = None

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "TaskRecord":
        for key in ("id", "class", "repo", "base_commit", "task"):
            if not data.get(key):
                raise TaskRecordError(f"missing field: {key}")
        if data["class"] not in TASK_CLASSES:
            raise TaskRecordError(f"unknown task class: {data['class']}")
        if not _SHA.match(data["base_commit"]):
            raise TaskRecordError(f"base_commit is not a full commit SHA: {data['base_commit']}")
        gold = []
        for g in data.get("gold_context", []):
            if g["start_line"] < 1 or g["end_line"] < g["start_line"]:
                raise TaskRecordError(f"invalid line range in gold context: {g}")
            gold.append(
                GoldLocation(
                    path=g["path"],
                    start_line=g["start_line"],
                    end_line=g["end_line"],
                    symbol=g.get("symbol"),
                    verified_by_human=bool(g.get("verified_by_human", False)),
                )
            )
        if data["class"] == "T6" and not data.get("tests", {}).get("fail_to_pass"):
            raise TaskRecordError("T6 tasks need at least one fail_to_pass test")
        return cls(
            id=data["id"],
            task_class=data["class"],
            repo=data["repo"],
            base_commit=data["base_commit"],
            task=data["task"],
            gold_context=tuple(gold),
            tests=dict(data.get("tests", {})),
            strata=dict(data.get("strata", {})),
            canary=data.get("canary"),
        )

    @classmethod
    def from_json(cls, text: str) -> "TaskRecord":
        return cls.from_dict(json.loads(text))
