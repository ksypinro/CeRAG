"""Model clients for the in-house harness and for judges.

`AnthropicClient` calls the Messages API over HTTPS with the standard library only. `ScriptedClient`
replays canned responses for tests. Prices are never hard-coded: pass them in, or cost is reported as
unknown.
"""

from __future__ import annotations

import json
import math
import os
import re
import time
import urllib.error
import urllib.request
from dataclasses import dataclass, field
from typing import Any, Protocol


@dataclass
class ModelReply:
    content: list[dict[str, Any]]          # Messages API content blocks: text and tool_use
    stop_reason: str
    input_tokens: int = 0
    output_tokens: int = 0
    cache_read_tokens: int = 0     # input tokens served from the provider's prompt cache (NFR-094)

    @property
    def text(self) -> str:
        return "".join(b.get("text", "") for b in self.content if b.get("type") == "text")

    @property
    def tool_uses(self) -> list[dict[str, Any]]:
        return [b for b in self.content if b.get("type") == "tool_use"]


class ModelClient(Protocol):
    model: str

    def complete(self, system: str, messages: list[dict[str, Any]], tools: list[dict[str, Any]] | None = None,
                 max_tokens: int = 4096) -> ModelReply: ...


@dataclass(frozen=True)
class Prices:
    """US dollars per million tokens. Leave unset when unknown."""

    input_per_mtok: float | None = None
    output_per_mtok: float | None = None

    def cost(self, input_tokens: int, output_tokens: int) -> float | None:
        if self.input_per_mtok is None or self.output_per_mtok is None:
            return None
        return (input_tokens * self.input_per_mtok + output_tokens * self.output_per_mtok) / 1e6


class AnthropicClient:
    """Minimal Messages API client. Reads the key from ANTHROPIC_API_KEY."""

    URL = "https://api.anthropic.com/v1/messages"

    def __init__(self, model: str, api_key: str | None = None, timeout: float = 300, retries: int = 4):
        self.model = model
        self.api_key = api_key or os.environ.get("ANTHROPIC_API_KEY")
        if not self.api_key:
            raise RuntimeError("ANTHROPIC_API_KEY is not set")
        self.timeout = timeout
        self.retries = retries

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        body: dict[str, Any] = {"model": self.model, "max_tokens": max_tokens, "system": system,
                                "messages": messages}
        if tools:
            body["tools"] = tools
        req = urllib.request.Request(self.URL, data=json.dumps(body).encode(), method="POST", headers={
            "content-type": "application/json", "x-api-key": self.api_key, "anthropic-version": "2023-06-01"})
        delay = 2.0
        for attempt in range(self.retries + 1):
            try:
                with urllib.request.urlopen(req, timeout=self.timeout) as r:
                    data = json.loads(r.read())
                break
            except urllib.error.HTTPError as e:
                if e.code in (429, 500, 502, 503, 529) and attempt < self.retries:
                    time.sleep(delay)
                    delay *= 2
                    continue
                raise RuntimeError(f"model API error {e.code}: {e.read()[:500]!r}") from e
        usage = data.get("usage", {})
        return ModelReply(content=data.get("content", []), stop_reason=data.get("stop_reason", ""),
                          input_tokens=usage.get("input_tokens", 0) + usage.get("cache_read_input_tokens", 0)
                          + usage.get("cache_creation_input_tokens", 0),
                          output_tokens=usage.get("output_tokens", 0),
                          cache_read_tokens=usage.get("cache_read_input_tokens", 0))


def to_chat_messages(system: str, messages: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Messages API turns as OpenAI-style chat messages: `tool_use` blocks become `tool_calls`,
    `tool_result` blocks become `tool` messages, in the order they appear."""
    out: list[dict[str, Any]] = [{"role": "system", "content": system}] if system else []
    for m in messages:
        content = m.get("content")
        if isinstance(content, str):
            out.append({"role": m["role"], "content": content})
            continue
        if m["role"] == "assistant":
            text = "".join(b.get("text", "") for b in content if b.get("type") == "text")
            calls = [{"id": b["id"], "type": "function",
                      "function": {"name": b["name"], "arguments": json.dumps(b.get("input", {}))}}
                     for b in content if b.get("type") == "tool_use"]
            msg: dict[str, Any] = {"role": "assistant", "content": text or None}
            if calls:
                msg["tool_calls"] = calls
            out.append(msg)
            continue
        texts: list[str] = []
        for b in content:
            if b.get("type") == "tool_result":
                c = b.get("content", "")
                if isinstance(c, list):
                    c = "".join(x.get("text", "") for x in c if x.get("type") == "text")
                if b.get("is_error"):
                    c = f"Error: {c}"
                out.append({"role": "tool", "tool_call_id": b["tool_use_id"], "content": c})
            elif b.get("type") == "text":
                texts.append(b.get("text", ""))
        if texts:
            out.append({"role": "user", "content": "\n".join(texts)})
    return out


def from_chat_choice(data: dict[str, Any]) -> ModelReply:
    """An OpenAI-style chat completion as a Messages API reply. Tool arguments that are not valid JSON
    come back as `{"_unparsed": RAW}`, so the harness reports a bad call instead of crashing."""
    choice = (data.get("choices") or [{}])[0]
    msg = choice.get("message") or {}
    content: list[dict[str, Any]] = []
    if msg.get("content"):
        content.append({"type": "text", "text": msg["content"]})
    for c in msg.get("tool_calls") or []:
        fn = c.get("function") or {}
        raw = fn.get("arguments") or "{}"
        try:
            args = json.loads(raw)
            if not isinstance(args, dict):
                args = {"_unparsed": raw}
        except json.JSONDecodeError:
            args = {"_unparsed": raw}
        content.append({"type": "tool_use", "id": c.get("id") or f"call_{len(content)}",
                        "name": fn.get("name", ""), "input": args})
    finish = choice.get("finish_reason")
    stop = ("tool_use" if any(b["type"] == "tool_use" for b in content)
            else "max_tokens" if finish == "length" else "end_turn")
    usage = data.get("usage") or {}
    cached = (usage.get("prompt_tokens_details") or {}).get("cached_tokens", 0) or 0
    return ModelReply(content=content or [{"type": "text", "text": ""}], stop_reason=stop,
                      input_tokens=usage.get("prompt_tokens", 0), output_tokens=usage.get("completion_tokens", 0),
                      cache_read_tokens=cached)


class OpenRouterClient:
    """OpenRouter's OpenAI-compatible chat completions, behind the same interface as `AnthropicClient`
    (BP-58). Reads the key from CERAG_KEY_OPENROUTER; `CERAG_OPENROUTER_BASE` points it at a local
    stand-in for rehearsals. Only public data may be sent through it (the BP-58 approval)."""

    BASE = "https://openrouter.ai/api"

    def __init__(self, model: str, api_key: str | None = None, timeout: float = 300, retries: int = 4,
                 base: str | None = None):
        self.model = model
        self.api_key = api_key or os.environ.get("CERAG_KEY_OPENROUTER")
        if not self.api_key:
            raise RuntimeError("CERAG_KEY_OPENROUTER is not set")
        # As the Rust gateway does: BASE + /v1/chat/completions.
        self.base = (base or os.environ.get("CERAG_OPENROUTER_BASE") or self.BASE).rstrip("/")
        self.timeout = timeout
        self.retries = retries
        # What the provider says it charged, summed over calls: the smoke step's price check against the
        # ledger, which prices tokens from the price table.
        self.reported_usd = 0.0
        self.reported_calls = 0
        self._lock = __import__("threading").Lock()

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        body: dict[str, Any] = {"model": self.model, "max_tokens": max_tokens, "usage": {"include": True},
                                "messages": to_chat_messages(system, messages)}
        if tools:
            body["tools"] = [{"type": "function", "function": {"name": t["name"],
                                                                "description": t.get("description", ""),
                                                                "parameters": t.get("input_schema", {"type": "object"})}}
                             for t in tools]
        req = urllib.request.Request(f"{self.base}/v1/chat/completions", data=json.dumps(body).encode(), method="POST",
                                     headers={"content-type": "application/json",
                                              "authorization": f"Bearer {self.api_key}"})
        delay = 2.0
        for attempt in range(self.retries + 1):
            try:
                with urllib.request.urlopen(req, timeout=self.timeout) as r:
                    data = json.loads(r.read())
                break
            except urllib.error.HTTPError as e:
                if e.code in (429, 500, 502, 503, 529) and attempt < self.retries:
                    time.sleep(delay)
                    delay *= 2
                    continue
                raise RuntimeError(f"model API error {e.code}: {e.read()[:500]!r}") from e
        if data.get("error"):
            raise RuntimeError(f"model API error: {str(data['error'])[:500]}")
        cost = (data.get("usage") or {}).get("cost")
        if isinstance(cost, (int, float)):
            with self._lock:
                self.reported_usd += float(cost)
                self.reported_calls += 1
        return from_chat_choice(data)


REHEARSAL = "rehearsal"


def client_for(model: str) -> ModelClient:
    """`rehearsal` is the free stand-in (BP-58 step 0); `provider/model` IDs go to OpenRouter; bare IDs
    (`claude-haiku-5-5`) to Anthropic's API."""
    if model == REHEARSAL:
        return RehearsalClient()
    return OpenRouterClient(model) if "/" in model else AnthropicClient(model)


_PATH = re.compile(r"(?<![\w/.-])((?:[\w.-]+/)*[\w.-]+\.(?:py|pyi|cfg|toml|rst|txt|ini))(?::(\d+))?")
_WORD = re.compile(r"`([A-Za-z_][\w.]*)`|\b([A-Za-z_]+_[A-Za-z_\w]+|[a-z]+[A-Z]\w+|[A-Z][a-z]+[A-Z]\w+)\b")
_STOP = {"the", "and", "for", "with", "that", "this", "when", "from", "into", "have", "should", "would",
         "which", "files", "change", "changes", "include", "tests", "code", "issue", "find", "resolve"}


def _keywords(text: str, n: int) -> list[str]:
    """Identifiers first (backticked names, snake_case, camelCase), then the longest plain words."""
    seen: list[str] = []
    for m in _WORD.finditer(text):
        w = (m.group(1) or m.group(2)).split(".")[-1]
        if len(w) > 3 and w.lower() not in _STOP and w not in seen:
            seen.append(w)
    words = sorted({w for w in re.findall(r"[A-Za-z]{6,}", text) if w.lower() not in _STOP}, key=lambda w: (-len(w), w))
    for w in words:
        if w not in seen:
            seen.append(w)
    return seen[:n]


@dataclass
class _Rehearsal:
    """One conversation's plan."""

    plan: list[tuple[str, dict[str, Any]]]
    open_tool: str | None
    t3: bool
    seen: list[str] = field(default_factory=list)
    opened: set[str] = field(default_factory=set)


@dataclass
class RehearsalClient:
    """A deterministic stand-in for the live model (BP-58 step 0). It drives the real tools as a careful
    agent would (search for the task's identifiers, open what the searches found, answer with the files
    it saw) and counts tokens from the actual request size, so the rehearsal measures what a run reads
    without a paid call. It says nothing about answer quality.

    One client serves every run of a harness, in parallel workers, so each conversation keeps its own
    state, keyed by its first message and its tools."""

    searches: int = 3
    opens: int = 3
    model: str = "rehearsal"
    chars_per_token: float = 3.5
    _runs: dict[str, _Rehearsal] = field(default_factory=dict)
    _lock: Any = field(default_factory=lambda: __import__("threading").Lock())

    def _start(self, prompt: str, tools: list[dict[str, Any]]) -> _Rehearsal:
        # B0's tools are `search` and `read_file`; CERAG's are presented as `cerag_search`, `cerag_open`.
        names = {t["name"].removeprefix("cerag_"): t["name"] for t in tools}
        key = "pattern" if "read_file" in names else "query"
        plan = [(names["search"], {key: w}) for w in _keywords(prompt, self.searches)] if "search" in names else []
        return _Rehearsal(plan, names.get("read_file") or names.get("open"), '"affected"' in prompt)

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        size = len(system) + len(json.dumps(messages)) + len(json.dumps(tools or []))
        input_tokens = math.ceil(size / self.chars_per_token)
        prompt = messages[0]["content"] if isinstance(messages[0]["content"], str) else json.dumps(messages[0])
        key = f"{len(json.dumps(tools or []))}:{prompt}"
        with self._lock:
            if len(messages) == 1 or key not in self._runs:
                self._runs[key] = self._start(prompt, tools or [])
            run = self._runs[key]
        last = messages[-1]["content"] if len(messages) > 1 else []
        for b in last if isinstance(last, list) else []:
            c = b.get("content", "")
            c = c if isinstance(c, str) else json.dumps(c)
            for m in _PATH.finditer(c):
                if m.group(1) not in run.seen and not m.group(1).startswith("."):
                    run.seen.append(m.group(1))
        if not run.plan and run.open_tool and len(run.opened) < self.opens:
            for p in run.seen:
                if p not in run.opened:
                    run.opened.add(p)
                    arg = ({"path": p, "start_line": 1, "end_line": 120} if run.open_tool == "read_file"
                           else {"target": f"{p}:1-120"})
                    run.plan.append((run.open_tool, arg))
                    break
        if run.plan:
            name, args = run.plan.pop(0)
            content = [{"type": "tool_use", "id": f"r{len(messages)}", "name": name, "input": args}]
            return ModelReply(content=content, stop_reason="tool_use", input_tokens=input_tokens,
                              output_tokens=40)
        found = run.seen[:8] if run.t3 else [f"{p}:1-120" for p in run.seen[:5]]
        text = json.dumps({"affected" if run.t3 else "locations": found})
        return ModelReply(content=[{"type": "text", "text": f"Done.\n{text}"}], stop_reason="end_turn",
                          input_tokens=input_tokens, output_tokens=60 + len(text) // 4)


@dataclass
class ScriptedClient:
    """Replays replies in order. Each reply is text, or a list of content blocks."""

    replies: list[Any]
    model: str = "scripted"
    calls: list[dict[str, Any]] = field(default_factory=list)

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        self.calls.append({"system": system, "messages": messages, "tools": tools})
        if not self.replies:
            return ModelReply(content=[{"type": "text", "text": ""}], stop_reason="end_turn")
        r = self.replies.pop(0)
        content = [{"type": "text", "text": r}] if isinstance(r, str) else r
        stop = "tool_use" if any(b.get("type") == "tool_use" for b in content) else "end_turn"
        return ModelReply(content=content, stop_reason=stop, input_tokens=100, output_tokens=20)
