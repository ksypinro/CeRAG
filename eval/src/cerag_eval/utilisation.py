"""Explored versus used (CTX-052) and the read-path outcomes (REL-043), from run bundles (BP-34).

For every `context_pack` a run made, each item is matched against what the run did afterwards:
- **cited:** the final answer cites its file at an overlapping line range (or the whole file);
- **opened:** a later `open` call targets its file at an overlapping range, or a harness read opens
  the file;
- **edited:** a harness edit writes the file.

An item is **used** when any of the three holds. Utilisation is reported per expansion rule and per
category, the input BP-19's rule tuning takes (EVAL-060).

Read-path outcomes (REL-043), over every retrieval result (`search`, `symbol`, `references`,
`context_pack`): the share cited, opened or edited; tokens returned per task; the stale-answer rate
(responses whose scope was stale); the empty-result rate.
"""

from __future__ import annotations

import re
from collections import defaultdict
from dataclasses import dataclass, field
from typing import Any, Iterable

from .recorder import Bundle

RETRIEVAL = ("search", "symbol", "references", "context_pack")
EDIT_TOOLS = ("edit_file", "write_file", "apply_patch", "str_replace", "create_file")
READ_TOOLS = ("read_file", "cat", "view")
CITATION = re.compile(r"([\w./-]+\.\w+)(?::(\d+)(?:-(\d+))?)?(?:@[0-9a-f]{7,40})?")


@dataclass
class Span:
    path: str
    start: int = 0  # 0: the whole file
    end: int = 0

    def overlaps(self, other: "Span") -> bool:
        if self.path != other.path:
            return False
        if self.start == 0 or other.start == 0:
            return True
        return self.start <= (other.end or other.start) and other.start <= (self.end or self.start)


def span(target: str) -> Span:
    """A path, `path:LINE`, `path:START-END` or a citation, as a span."""
    t = target.split("@", 1)[0]
    m = re.match(r"^(.*?):(\d+)(?:-(\d+))?$", t)
    if m:
        return Span(m.group(1), int(m.group(2)), int(m.group(3) or m.group(2)))
    return Span(t.split("#", 1)[0])


@dataclass
class Counts:
    items: int = 0
    cited: int = 0
    opened: int = 0
    edited: int = 0
    used: int = 0

    def add(self, cited: bool, opened: bool, edited: bool) -> None:
        self.items += 1
        self.cited += cited
        self.opened += opened
        self.edited += edited
        self.used += cited or opened or edited

    def rate(self) -> float:
        return self.used / self.items if self.items else float("nan")


@dataclass
class Report:
    by_rule: dict[str, Counts] = field(default_factory=lambda: defaultdict(Counts))
    by_category: dict[str, Counts] = field(default_factory=lambda: defaultdict(Counts))
    retrieved: Counts = field(default_factory=Counts)
    responses: int = 0
    empty: int = 0
    stale: int = 0
    tokens_per_task: list[int] = field(default_factory=list)


def _timeline(b: Bundle) -> list[tuple[tuple, str, dict[str, Any]]]:
    """CERAG tool exchanges and harness tool calls, in order."""
    out = []
    for e in b.index():
        if e.get("kind") == "tool":
            x = b.tool_exchange(e["hash"])
            if x:
                out.append(((e.get("ts_ms", 0), e.get("seq", 0)), "cerag", x))
    for e in b.events():
        if e.get("event") == "harness_tool_called":
            out.append(((e.get("ts_ms", 0), e.get("seq", 0)), "harness", e))
    out.sort(key=lambda t: t[0])
    return out


def analyse(bundles: Iterable[Bundle]) -> Report:
    r = Report()
    for b in bundles:
        events = _timeline(b)
        answer = b.result().get("answer", "") or ""
        cited = [span(f"{m.group(1)}:{m.group(2)}-{m.group(3) or m.group(2)}" if m.group(2) else m.group(1))
                 for m in CITATION.finditer(answer)]
        tokens = 0
        for i, (_, src, x) in enumerate(events):
            if src != "cerag" or x.get("tool") not in RETRIEVAL or x.get("is_error"):
                continue
            resp = x.get("response") or {}
            r.responses += 1
            tokens += resp.get("tokens") or 0
            results = resp.get("results") or []
            r.empty += not results
            r.stale += (resp.get("scope") or {}).get("freshness") == "stale"
            later = events[i + 1:]
            opened = [span((y.get("args") or {}).get("target", "")) for _, s, y in later
                      if s == "cerag" and y.get("tool") == "open"]
            opened += [span(str((y.get("args") or {}).get("path", ""))) for _, s, y in later
                       if s == "harness" and y.get("tool") in READ_TOOLS]
            edited = {str((y.get("args") or {}).get("path") or (y.get("args") or {}).get("file_path") or "")
                      for _, s, y in later if s == "harness" and y.get("tool") in EDIT_TOOLS}
            for item in results:
                sp = span(item.get("citation", ""))
                c = any(sp.overlaps(x) for x in cited)
                o = any(sp.overlaps(x) for x in opened)
                e = sp.path in edited
                r.retrieved.add(c, o, e)
                data = item.get("data") or {}
                if x.get("tool") == "context_pack" and data.get("kind") == "context":
                    r.by_rule[data.get("rule") or "?"].add(c, o, e)
                    r.by_category[data.get("category") or "?"].add(c, o, e)
        r.tokens_per_task.append(tokens)
    return r


def markdown(r: Report) -> str:
    def table(title: str, rows: dict[str, Counts]) -> list[str]:
        md = [f"| {title} | Items | Cited | Opened | Edited | Used |", "|---|---|---|---|---|---|"]
        for k, c in sorted(rows.items(), key=lambda kv: -kv[1].items):
            md.append(f"| {k} | {c.items} | {c.cited} | {c.opened} | {c.edited} | {c.rate():.0%} |")
        return md
    n = r.responses or 1
    md = ["# Explored versus used (CTX-052) and read-path outcomes (REL-043)", "",
          f"- Retrieved items used (cited, opened or edited): {r.retrieved.used}/{r.retrieved.items} "
          f"({r.retrieved.rate():.0%})",
          f"- Tokens returned per task: {sum(r.tokens_per_task) / max(len(r.tokens_per_task), 1):,.0f}",
          f"- Stale-answer rate: {r.stale / n:.1%} ({r.stale} of {r.responses} responses)",
          f"- Empty-result rate: {r.empty / n:.1%}", ""]
    md += ["## Context-pack items by rule", ""] + table("Rule", r.by_rule)
    md += ["", "## By category", ""] + table("Category", r.by_category)
    return "\n".join(md) + "\n"
