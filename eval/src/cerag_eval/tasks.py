"""Evaluation task records (requirement.md Appendix C).

A task record describes one evaluation task: the repository and base commit it runs against, the
task text, the gold answer for its class, the tests that grade it, and the strata used to slice
results. Records are stored one per line in JSONL files.

Gold answers by class:

- T1 (navigation): ``gold_context``, the locations that answer the question.
- T2 (explanation): ``gold_context`` plus ``rubric``, a list of facts a correct answer states.
- T3 (impact analysis): ``gold_affected``, the files (and optionally symbols) a change affects.
- T4, T5: ``gold_context`` (seeded defects or root-cause locations).
- T6 (code change): ``tests.fail_to_pass`` and ``tests.pass_to_pass``, run in ``environment``.
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Iterable, Iterator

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
class Environment:
    """How to build and test the task's repository inside a container."""

    image: str
    install: str = ""
    test: str = ""
    junit: str = "/tmp/junit.xml"

    @classmethod
    def from_dict(cls, d: dict[str, Any]) -> "Environment":
        if not d.get("image"):
            raise TaskRecordError("environment.image is required")
        return cls(image=d["image"], install=d.get("install", ""), test=d.get("test", ""),
                   junit=d.get("junit", "/tmp/junit.xml"))


@dataclass(frozen=True)
class TaskRecord:
    id: str
    task_class: str
    repo: str
    base_commit: str
    task: str
    gold_context: tuple[GoldLocation, ...] = ()
    gold_affected: tuple[str, ...] = ()
    rubric: tuple[str, ...] = ()
    tests: dict[str, Any] = field(default_factory=dict)
    environment: Environment | None = None
    strata: dict[str, str] = field(default_factory=dict)
    canary: str | None = None
    created_from: dict[str, Any] = field(default_factory=dict)
    human_minutes: float | None = None

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> "TaskRecord":
        for key in ("id", "class", "repo", "base_commit", "task"):
            if not data.get(key):
                raise TaskRecordError(f"missing field: {key}")
        cls_ = data["class"]
        if cls_ not in TASK_CLASSES:
            raise TaskRecordError(f"unknown task class: {cls_}")
        if not _SHA.match(data["base_commit"]):
            raise TaskRecordError(f"base_commit is not a full commit SHA: {data['base_commit']}")
        minutes = data.get("human_minutes")
        if minutes is not None and (
            isinstance(minutes, bool) or not isinstance(minutes, (int, float))
            or not 0 < minutes < math.inf
        ):
            raise TaskRecordError("human_minutes must be a finite positive number")
        gold = []
        for g in data.get("gold_context", []):
            if g["start_line"] < 1 or g["end_line"] < g["start_line"]:
                raise TaskRecordError(f"invalid line range in gold context: {g}")
            gold.append(GoldLocation(path=g["path"], start_line=g["start_line"], end_line=g["end_line"],
                                     symbol=g.get("symbol"),
                                     verified_by_human=bool(g.get("verified_by_human", False))))
        tests = dict(data.get("tests", {}))
        env = Environment.from_dict(data["environment"]) if data.get("environment") else None
        if cls_ in ("T1", "T4", "T5") and not gold:
            raise TaskRecordError(f"{cls_} tasks need gold_context")
        if cls_ == "T2" and not (gold and data.get("rubric")):
            raise TaskRecordError("T2 tasks need gold_context and a rubric")
        if cls_ == "T3" and not data.get("gold_affected"):
            raise TaskRecordError("T3 tasks need gold_affected")
        if cls_ == "T6":
            if not tests.get("fail_to_pass"):
                raise TaskRecordError("T6 tasks need at least one fail_to_pass test")
            if env is None or not env.test:
                raise TaskRecordError("T6 tasks need an environment with a test command")
        return cls(
            id=data["id"], task_class=cls_, repo=data["repo"], base_commit=data["base_commit"],
            task=data["task"], gold_context=tuple(gold),
            gold_affected=tuple(data.get("gold_affected", [])), rubric=tuple(data.get("rubric", [])),
            tests=tests, environment=env, strata=dict(data.get("strata", {})),
            canary=data.get("canary"), created_from=dict(data.get("created_from", {})),
            human_minutes=minutes,
        )

    @classmethod
    def from_json(cls, text: str) -> "TaskRecord":
        return cls.from_dict(json.loads(text))

    def to_dict(self) -> dict[str, Any]:
        d = asdict(self)
        d["class"] = d.pop("task_class")
        for k in ("gold_context", "gold_affected", "rubric"):
            d[k] = list(d[k])
        if d["environment"] is None:
            del d["environment"]
        return {k: v for k, v in d.items() if v not in (None, {}, [])} | {"class": self.task_class}

    @property
    def gold_files(self) -> frozenset[str]:
        if self.task_class == "T3":
            return frozenset(self.gold_affected)
        return frozenset(g.path for g in self.gold_context)


def load_tasks(paths: Iterable[str | Path]) -> list[TaskRecord]:
    """Loads task records from JSONL files. Fails on the first invalid record, naming the line."""
    out: list[TaskRecord] = []
    seen: set[str] = set()
    for p in paths:
        for n, line in enumerate(Path(p).read_text().splitlines(), start=1):
            if not line.strip():
                continue
            try:
                rec = TaskRecord.from_json(line)
            except (TaskRecordError, KeyError, json.JSONDecodeError) as e:
                raise TaskRecordError(f"{p}:{n}: {e}") from e
            if rec.id in seen:
                raise TaskRecordError(f"{p}:{n}: duplicate task id {rec.id}")
            seen.add(rec.id)
            out.append(rec)
    return out


def write_jsonl(path: str | Path, rows: Iterable[dict[str, Any]]) -> int:
    n = 0
    with open(path, "w") as f:
        for r in rows:
            f.write(json.dumps(r, sort_keys=True) + "\n")
            n += 1
    return n


def read_jsonl(path: str | Path) -> Iterator[dict[str, Any]]:
    with open(path) as f:
        for line in f:
            if line.strip():
                yield json.loads(line)
