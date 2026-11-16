"""Model clients for the in-house harness and for judges.

`AnthropicClient` calls the Messages API over HTTPS with the standard library only. `ScriptedClient`
replays canned responses for tests. Prices are never hard-coded: pass them in, or cost is reported as
unknown.
"""

from __future__ import annotations

import json
import os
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
