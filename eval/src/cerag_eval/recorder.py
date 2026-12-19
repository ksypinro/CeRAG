"""Run bundles and model cassettes (BP-57).

A run bundle is one directory holding everything needed to explain a run and to replay it without
paying again. The `cerag` binary writes its half when `CERAG_RECORD` points at the directory (tool
events, decision records, spans, metrics and the tool cassette). This module writes the harness's half:

    manifest.json           the task, profile, harness, seed, model, prices and build
    events.jsonl            harness events: model calls and the tool calls the model made
    cassette/model/<hash>   each model request with its replies, keyed by a hash of the request
    cassette/index.jsonl    the order of model and tool exchanges
    blobs/<hash>.txt        full tool results as the model saw them
    ledger.json             the cost of every model call in the run
    result.json             the graded result row and the answer

`RecordingClient` wraps a model client and records each exchange. `ReplayClient` serves a recorded run:
the same requests get the same replies, at no cost. The first request that was never recorded raises
`Divergence`, which says which turn changed and what in the model's input differs.

Bundles hold tool results as the model saw them. CERAG's tools return redacted text; the shell tools of
profile B0 return file content as it is. Treat a bundle like the repository it came from.
"""

from __future__ import annotations

import difflib
import hashlib
import json
import os
import re
import threading
import time
from pathlib import Path
from typing import Any

from .model import ModelClient, ModelReply, Prices

SCHEMA_VERSION = 1


def canonical(value: Any) -> str:
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False, default=str)


def request_hash(model: str, system: str, messages: list[dict[str, Any]], tools: list[dict[str, Any]] | None,
                 max_tokens: int) -> str:
    body = canonical({"model": model, "system": system, "messages": messages, "tools": tools or [],
                      "max_tokens": max_tokens})
    return hashlib.sha256(body.encode()).hexdigest()[:32]


def read_jsonl(path: Path) -> list[dict[str, Any]]:
    if not path.exists():
        return []
    out = []
    for line in path.read_text().splitlines():
        line = line.strip()
        if line:
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return out


class Bundle:
    """One run's bundle directory."""

    def __init__(self, directory: Path | str, tag: str | None = None):
        self.dir = Path(directory)
        self.dir.mkdir(parents=True, exist_ok=True)
        self.tag = tag
        self._lock = threading.Lock()
        self._seq = 0
        self._model_calls = 0
        self.ledger: list[dict[str, Any]] = []

    # ------------------------------------------------------------------ writing

    def _base(self) -> dict[str, Any]:
        with self._lock:
            seq = self._seq
            self._seq += 1
        rec = {"v": SCHEMA_VERSION, "ts_ms": int(time.time() * 1000), "pid": os.getpid(), "seq": seq}
        if self.tag:
            rec["tag"] = self.tag
        return rec

    def _append(self, name: str, rec: dict[str, Any]) -> None:
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        with self._lock, open(path, "a") as f:
            f.write(json.dumps(rec, sort_keys=True, default=str) + "\n")

    def _write(self, name: str, value: Any) -> Path:
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_name(path.name + f".tmp-{os.getpid()}")
        tmp.write_text(json.dumps(value, indent=1, sort_keys=True, default=str) + "\n")
        tmp.replace(path)
        return path

    def write_manifest(self, **fields: Any) -> None:
        self._write("manifest.json", {"v": SCHEMA_VERSION, "created_ms": int(time.time() * 1000), **fields})

    def event(self, component: str, event: str, **fields: Any) -> None:
        self._append("events.jsonl", {**self._base(), "component": component, "event": event, **fields})

    def blob(self, text: str) -> str:
        h = hashlib.sha256(text.encode()).hexdigest()[:32]
        path = self.dir / "blobs" / f"{h}.txt"
        if not path.exists():
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        return h

    def blob_text(self, h: str | None) -> str | None:
        """A blob's text, or None when it is not in the bundle."""
        path = self.dir / "blobs" / f"{h}.txt" if h else None
        return path.read_text(errors="replace") if path is not None and path.exists() else None

    def harness_tool(self, name: str, args: dict[str, Any], result: str, ok: bool, duration_s: float,
                     trace_id: str | None = None) -> None:
        """A tool call as the model made it and the text it got back."""
        self.event("harness", "harness_tool_called", tool=name, args=args, status="ok" if ok else "error",
                   duration_ms=round(duration_s * 1000, 3), result_chars=len(result), result_blob=self.blob(result),
                   trace_id=trace_id)

    def model_exchange(self, model: str, system: str, messages: list[dict[str, Any]],
                       tools: list[dict[str, Any]] | None, max_tokens: int, reply: ModelReply,
                       duration_s: float, usd: float | None, trace_id: str | None = None) -> str:
        h = request_hash(model, system, messages, tools, max_tokens)
        path = self.dir / "cassette" / "model" / f"{h}.json"
        with self._lock:
            turn = self._model_calls
            self._model_calls += 1
            entry = json.loads(path.read_text()) if path.exists() else {
                "v": SCHEMA_VERSION,
                "request": {"model": model, "system": system, "messages": messages, "tools": tools or [],
                            "max_tokens": max_tokens},
                "replies": []}
            entry["replies"].append({"content": reply.content, "stop_reason": reply.stop_reason,
                                     "input_tokens": reply.input_tokens, "output_tokens": reply.output_tokens})
        self._write(f"cassette/model/{h}.json", entry)
        self._append("cassette/index.jsonl", {**self._base(), "kind": "model", "hash": h, "turn": turn})
        self.event("model", "model_called", model=model, turn=turn, request_hash=h,
                   input_tokens=reply.input_tokens, output_tokens=reply.output_tokens, usd=usd,
                   stop_reason=reply.stop_reason, duration_ms=round(duration_s * 1000, 3),
                   tool_uses=len(reply.tool_uses), trace_id=trace_id)
        self.ledger.append({"turn": turn, "model": model, "input_tokens": reply.input_tokens,
                            "output_tokens": reply.output_tokens, "usd": usd})
        return h

    def write_result(self, row: dict[str, Any], answer: str) -> None:
        self._write("result.json", {**row, "answer": answer})
        known = [e["usd"] for e in self.ledger if e["usd"] is not None]
        self._write("ledger.json", {
            "v": SCHEMA_VERSION, "entries": self.ledger, "usd": sum(known) if known else None,
            "calls_with_unknown_price": sum(1 for e in self.ledger if e["usd"] is None),
            "input_tokens": sum(e["input_tokens"] for e in self.ledger),
            "output_tokens": sum(e["output_tokens"] for e in self.ledger)})
        merged = merge_metrics(self.dir)
        if merged:
            self._write("metrics.json", merged)

    # ------------------------------------------------------------------ reading

    def manifest(self) -> dict[str, Any]:
        p = self.dir / "manifest.json"
        return json.loads(p.read_text()) if p.exists() else {}

    def result(self) -> dict[str, Any]:
        p = self.dir / "result.json"
        return json.loads(p.read_text()) if p.exists() else {}

    def events(self) -> list[dict[str, Any]]:
        return sorted(read_jsonl(self.dir / "events.jsonl"), key=_order)

    def decisions(self) -> list[dict[str, Any]]:
        return sorted(read_jsonl(self.dir / "decisions.jsonl"), key=_order)

    def index(self) -> list[dict[str, Any]]:
        return sorted(read_jsonl(self.dir / "cassette" / "index.jsonl"), key=_order)

    def tool_exchange(self, h: str) -> dict[str, Any] | None:
        if not isinstance(h, str) or not re.fullmatch(r"[A-Za-z0-9_-]{1,128}", h):
            return None
        p = self.dir / "cassette" / "tools" / f"{h}.json"
        return json.loads(p.read_text()) if p.exists() else None

    def model_requests(self) -> list[dict[str, Any]]:
        """Recorded model requests in the order they were made."""
        out = []
        for e in self.index():
            if e.get("kind") == "model":
                p = self.dir / "cassette" / "model" / f"{e['hash']}.json"
                if p.exists():
                    out.append(json.loads(p.read_text())["request"])
        return out


def _order(rec: dict[str, Any]) -> tuple[int, int, int]:
    return rec.get("ts_ms", 0), rec.get("pid", 0), rec.get("seq", 0)


def merge_metrics(directory: Path) -> dict[str, Any] | None:
    """Merges the per-process snapshots in `metrics/` (written by `cerag`): counters and buckets add."""
    parts = []
    for p in sorted((directory / "metrics").glob("*.json")):
        try:
            parts.append(json.loads(p.read_text()))
        except json.JSONDecodeError:
            continue
    if not parts:
        return None
    counters: dict[str, int] = {}
    hists: dict[str, dict[str, Any]] = {}
    gauges: dict[str, float] = {}
    for s in parts:
        for k, v in s.get("gauges", {}).items():
            gauges[k] = gauges.get(k, 0.0) + v
        for k, v in s.get("counters", {}).items():
            counters[k] = counters.get(k, 0) + v
        for k, h in s.get("histograms", {}).items():
            m = hists.setdefault(k, {"count": 0, "sum": 0.0, "min": h["min"], "max": h["max"],
                                     "buckets": [0] * len(h["buckets"])})
            m["count"] += h["count"]
            m["sum"] += h["sum"]
            m["min"] = min(m["min"], h["min"])
            m["max"] = max(m["max"], h["max"])
            m["buckets"] = [a + b for a, b in zip(m["buckets"], h["buckets"])]
    return {"bucket_bounds": parts[0].get("bucket_bounds", []), "counters": counters, "histograms": hists,
            "gauges": gauges}


class RecordingClient:
    """Records every exchange with the wrapped client into a bundle."""

    def __init__(self, inner: ModelClient, bundle: Bundle, prices: Prices = Prices(), trace_id: str | None = None):
        self.inner = inner
        self.bundle = bundle
        self.prices = prices
        self.trace_id = trace_id
        self.model = inner.model

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        # The request is copied before the call: callers extend `messages` in place afterwards.
        snapshot = json.loads(json.dumps(messages, default=str))
        start = time.time()
        reply = self.inner.complete(system, messages, tools=tools, max_tokens=max_tokens)
        self.bundle.model_exchange(self.model, system, snapshot, tools, max_tokens, reply, time.time() - start,
                                   self.prices.cost(reply.input_tokens, reply.output_tokens), self.trace_id)
        return reply


class Divergence(RuntimeError):
    """A replayed run asked the model something that was never recorded."""

    def __init__(self, turn: int, detail: dict[str, Any]):
        self.turn = turn
        self.detail = detail
        super().__init__(f"replay diverged at model turn {turn}: {detail.get('summary', 'the request changed')}")


def _tool_use_names(messages: list[dict[str, Any]]) -> dict[str, dict[str, Any]]:
    out = {}
    for m in messages:
        if m.get("role") == "assistant" and isinstance(m.get("content"), list):
            for b in m["content"]:
                if b.get("type") == "tool_use":
                    out[b.get("id", "")] = {"name": b.get("name"), "input": b.get("input")}
    return out


def explain_divergence(recorded: dict[str, Any] | None, request: dict[str, Any]) -> dict[str, Any]:
    """What differs between the request recorded at a turn and the request made now."""
    if recorded is None:
        return {"summary": "the recorded run had no model call at this turn", "kind": "extra_turn"}
    for key in ("model", "system", "tools", "max_tokens"):
        if canonical(recorded.get(key)) != canonical(request.get(key)):
            return {"summary": f"the request's `{key}` changed", "kind": f"{key}_changed"}
    old, new = recorded.get("messages", []), request.get("messages", [])
    uses = _tool_use_names(new)
    for i, (a, b) in enumerate(zip(old, new)):
        if canonical(a) == canonical(b):
            continue
        ca, cb = a.get("content"), b.get("content")
        if isinstance(ca, list) and isinstance(cb, list):
            for x, y in zip(ca, cb):
                if canonical(x) != canonical(y) and y.get("type") == "tool_result":
                    use = uses.get(y.get("tool_use_id", ""), {})
                    before, after = str(x.get("content", "")), str(y.get("content", ""))
                    diff = list(difflib.unified_diff(before.splitlines(), after.splitlines(), "recorded",
                                                     "replayed", lineterm="", n=1))
                    return {"summary": f"the result of `{use.get('name')}` changed", "kind": "tool_result_changed",
                            "message_index": i, "tool": use.get("name"), "args": use.get("input"),
                            "diff": diff[:40]}
        return {"summary": f"message {i} changed", "kind": "message_changed", "message_index": i}
    return {"summary": "the number of messages changed", "kind": "message_count_changed",
            "recorded_messages": len(old), "replayed_messages": len(new)}


class ReplayClient:
    """Serves a recorded run from its bundle. Costs nothing and never reaches a network."""

    def __init__(self, bundle: Bundle, model: str | None = None):
        self.bundle = bundle
        self.model = model or bundle.manifest().get("model") or "replay"
        self._served: dict[str, int] = {}
        self._turn = 0
        self._recorded = bundle.model_requests()

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        turn = self._turn
        self._turn += 1
        h = request_hash(self.model, system, messages, tools, max_tokens)
        path = self.bundle.dir / "cassette" / "model" / f"{h}.json"
        n = self._served.get(h, 0)
        replies = json.loads(path.read_text())["replies"] if path.exists() else []
        if n >= len(replies):
            recorded = self._recorded[turn] if turn < len(self._recorded) else None
            request = {"model": self.model, "system": system, "messages": messages, "tools": tools or [],
                       "max_tokens": max_tokens}
            raise Divergence(turn, explain_divergence(recorded, request))
        self._served[h] = n + 1
        r = replies[n]
        return ModelReply(content=r["content"], stop_reason=r["stop_reason"], input_tokens=r["input_tokens"],
                          output_tokens=r["output_tokens"])
