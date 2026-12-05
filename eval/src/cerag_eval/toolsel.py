"""Tool-selection evaluation (TOOL-002, BP-13).

Each labelled query (`eval/sets/tool-selection.jsonl`: `query`, the right `tool`, optionally the key
`args`) is put to an agent that has CERAG's core tools, and the first CERAG tool it calls is recorded.
Accuracy is reported per harness with a Wilson interval, with per-tool recall, a confusion matrix and
every miss. The M1 gate requires at least 0.90 on each of three harnesses.

Harnesses:

- `shell`: the tool definitions from the pinned manifest (`docs/tools/manifest.json`) on the Messages
  API. No binary or repository is needed, and `--descriptions` can try description variants before the
  manifest changes (the tuning loop).
- `claude-code` and `codex`: the real CLIs with `cerag mcp` as their MCP server over a repository, so the
  definitions are exactly what an agent receives. A first call to anything else (Codex's shell, say)
  counts as a miss.
"""

from __future__ import annotations

import json
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import Any, Callable

from . import cerag_tools
from .adapters import ClaudeCodeAdapter, CodexAdapter, _run_cli, cerag_home
from .model import ModelClient
from .profiles import CORE_TOOLS
from .stats import wilson
from .tasks import read_jsonl

THRESHOLD = 0.90

SELECT_SYSTEM = (
    "You are a coding agent working in a software repository. Choose the single tool that best serves the "
    "user's request and call it once, with suitable arguments. Do not answer in prose."
)


@dataclass(frozen=True)
class Item:
    query: str
    tool: str
    args: dict[str, Any] = field(default_factory=dict)


FULL_ONLY = ("graph", "dependencies", "tests", "impact", "context_pack", "validate", "issues", "index_status")


def load_set(path: Path | str, profile: str = "core") -> list[Item]:
    """The labelled items whose right tool is in `profile` (`core`: the eight core tools; `full`: also
    `graph`, `dependencies`, `tests`, `impact`, `context_pack`, `validate`, `issues` and `index_status`)."""
    stable = CORE_TOOLS + FULL_ONLY
    # BP-47 added a discovery-only tool to the shared fixture, outside the fixed profiles.
    known = stable + ("builds",)
    wanted = stable if profile == "full" else CORE_TOOLS
    items = []
    for i, d in enumerate(read_jsonl(path), start=1):
        if d.get("tool") not in known:
            raise ValueError(f"{path}:{i}: tool {d.get('tool')!r} is not a CERAG read tool")
        if d["tool"] not in wanted:
            continue
        if not isinstance(d.get("query"), str) or not d["query"].strip():
            raise ValueError(f"{path}:{i}: query is missing")
        items.append(Item(d["query"], d["tool"], dict(d.get("args") or {})))
    return items


@dataclass
class Choice:
    harness: str
    seed: int
    query: str
    expected: str
    chosen: str | None
    args: dict[str, Any]
    correct: bool
    args_match: bool | None   # None when the item labels no arguments
    error: str | None = None
    variant: str | None = None


# A selector maps a query to (chosen operation or None, its arguments, an error or None).
Selector = Callable[[str], tuple[str | None, dict[str, Any], str | None]]


def _norm(v: Any) -> Any:
    return v.strip().strip("/").lower() if isinstance(v, str) else v


def args_match(expected: dict[str, Any], got: dict[str, Any]) -> bool | None:
    """Whether every labelled argument is present with the labelled value (strings compared loosely)."""
    if not expected:
        return None
    return all(_norm(got.get(k)) == _norm(v) for k, v in expected.items())


def shell_selector(client: ModelClient, manifest: Path, descriptions: dict[str, str] | None = None,
                   profile: str = "core") -> Selector:
    defs = cerag_tools.anthropic_tools(cerag_tools.manifest_tools(manifest, profile), descriptions)

    def select(query: str):
        reply = client.complete(SELECT_SYSTEM, [{"role": "user", "content": query}], tools=defs, max_tokens=1024)
        uses = reply.tool_uses
        if not uses:
            return None, {}, "no tool call"
        return cerag_tools.operation(uses[0]["name"]), dict(uses[0].get("input") or {}), None
    return select


def first_cerag_call(events: list[dict[str, Any]], harness: str) -> tuple[str | None, dict[str, Any], str | None]:
    """The first tool call in a Claude Code stream or Codex event list. Non-CERAG calls count as chosen."""
    for ev in events:
        if harness == "claude-code" and ev.get("type") == "assistant":
            for b in ev.get("message", {}).get("content", []):
                if b.get("type") == "tool_use":
                    return cerag_tools.operation(b.get("name", "")), dict(b.get("input") or {}), None
        if harness == "codex" and ev.get("type") in ("item.started", "item.completed"):
            item = ev.get("item") or {}
            kind = item.get("type")
            if kind == "mcp_tool_call":
                args = item.get("arguments") or {}
                if isinstance(args, str):
                    try:
                        args = json.loads(args)
                    except json.JSONDecodeError:
                        args = {}
                return cerag_tools.operation(str(item.get("tool", ""))), args, None
            if kind == "command_execution":
                return "shell", {"command": item.get("command", "")}, None
        if ev.get("type") in ("_timeout", "_error"):
            return None, {}, ev.get("message", ev["type"])
    return None, {}, "no tool call"


def cli_selector(harness: str, repo: Path, model: str | None = None, timeout: int = 180,
                 max_budget_usd: float = 0.5) -> Selector:
    """Claude Code or Codex with CERAG as their MCP server over `repo` (indexed first). Only the first call
    is scored; Claude Code's spend per query is capped with `--max-budget-usd`, Codex's by the timeout."""
    home = cerag_home(repo)
    cerag_tools.ensure_index(repo, home)
    config = home / f"toolsel-{harness}.json"
    config.write_text(json.dumps(cerag_tools.mcp_config(repo.resolve(), home)))

    def select(query: str):
        if harness == "claude-code":
            cmd = ClaudeCodeAdapter(model=model).command(f"{SELECT_SYSTEM}\n\n{query}", config) + \
                ["--max-budget-usd", str(max_budget_usd)]
        else:
            cmd = CodexAdapter(model=model).command(f"{SELECT_SYSTEM}\n\n{query}", repo, home)
        return first_cerag_call(list(_run_cli(cmd, repo, timeout)), harness)
    return select


def evaluate(items: list[Item], selectors: dict[str, Selector], seeds: int = 1, workers: int = 4,
             variant: str | None = None) -> list[Choice]:
    jobs = [(h, s, it) for h in selectors for s in range(seeds) for it in items]

    def one(job):
        h, s, it = job
        try:
            chosen, args, err = selectors[h](it.query)
        except Exception as e:  # a failed call is a miss, never dropped
            chosen, args, err = None, {}, f"{type(e).__name__}: {e}"
        return Choice(h, s, it.query, it.tool, chosen, args, chosen == it.tool, args_match(it.args, args), err,
                      variant)

    with ThreadPoolExecutor(max_workers=workers) as pool:
        return list(pool.map(one, jobs))


def summary(choices: list[Choice]) -> dict[str, Any]:
    """Per harness: accuracy with a Wilson interval, argument agreement, errors and whether it passes."""
    out: dict[str, Any] = {}
    by_h: dict[str, list[Choice]] = defaultdict(list)
    for c in choices:
        by_h[c.harness].append(c)
    for h, cs in sorted(by_h.items()):
        acc = wilson(sum(c.correct for c in cs), len(cs))
        labelled = [c for c in cs if c.args_match is not None and c.correct]
        out[h] = {"n": len(cs), "accuracy": acc.mean, "low": acc.low, "high": acc.high,
                  "args_agreement": (sum(bool(c.args_match) for c in labelled) / len(labelled)) if labelled else None,
                  "errors": sum(1 for c in cs if c.error), "passes": acc.mean >= THRESHOLD}
    return out


def write(choices: list[Choice], out: Path, title: str = "Tool selection") -> Path:
    out.mkdir(parents=True, exist_ok=True)
    with open(out / "toolsel.jsonl", "w") as f:
        for c in choices:
            f.write(json.dumps(asdict(c), sort_keys=True) + "\n")
    s = summary(choices)
    (out / "toolsel-summary.json").write_text(json.dumps(s, indent=1, sort_keys=True))
    md = [f"# {title}", "", f"Threshold: {THRESHOLD:.0%} per harness (TOOL-002, M1 gate).", "",
          "| Harness | Choices | Accuracy (95% CI) | Argument agreement | Errors | Passes |", "|---|---|---|---|---|---|"]
    for h, r in s.items():
        aa = "n/a" if r["args_agreement"] is None else f"{r['args_agreement']:.0%}"
        md.append(f"| {h} | {r['n']} | {r['accuracy']:.1%} [{r['low']:.1%}, {r['high']:.1%}] | {aa} | "
                  f"{r['errors']} | {'yes' if r['passes'] else 'no'} |")
    for h in s:
        cs = [c for c in choices if c.harness == h]
        md += ["", f"## {h}", "", "| Expected | Recall | Chosen instead |", "|---|---|---|"]
        for tool in CORE_TOOLS:
            mine = [c for c in cs if c.expected == tool]
            if not mine:
                continue
            wrong = Counter(c.chosen or "none" for c in mine if not c.correct)
            md.append(f"| {tool} | {sum(c.correct for c in mine)}/{len(mine)} | "
                      f"{', '.join(f'{k} ×{v}' for k, v in wrong.most_common()) or '—'} |")
        misses = [c for c in cs if not c.correct]
        if misses:
            md += ["", "Misses:", ""]
            md += [f"- `{c.expected}` → `{c.chosen or 'none'}`: {c.query}{f' ({c.error})' if c.error else ''}"
                   for c in misses]
    path = out / "toolsel.md"
    path.write_text("\n".join(md) + "\n")
    return path


def load_choices(path: Path) -> list[Choice]:
    return [Choice(**d) for d in read_jsonl(path)]
