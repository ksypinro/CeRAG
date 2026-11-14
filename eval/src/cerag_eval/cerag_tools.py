"""CERAG's tools for the B1 profile (BP-13).

B1 gives an agent CERAG's core read tools instead of shell-style tools (requirement.md Section 11.3):
ranked lexical and symbol search, outline, open-range, tree, repo map and history. Every harness reaches
them the way a real agent does, through `cerag mcp` on stdio:

- the in-house harness speaks MCP to `cerag mcp` itself ([`McpSession`], [`CeragExecutor`]);
- Claude Code and Codex are configured with `cerag mcp` as their only MCP server.

The workspace is indexed first (`cerag index`) into a CERAG home private to the run directory, so runs
never touch the user's own index. `cerag mcp --no-daemon` serves from its own process: each run is
isolated, and nothing outlives it.
"""

from __future__ import annotations

import json
import os
import shutil
import subprocess
import threading
import time
from pathlib import Path
from typing import Any

PROTOCOL = "2025-11-25"
NAMESPACE = "cerag_"
_index_lock = threading.Lock()


def binary() -> str:
    """The `cerag` executable as an absolute path: `$CERAG_BIN`, else `cerag` on the PATH. Absolute because
    `cerag mcp` runs with the workspace as its working directory."""
    b = os.environ.get("CERAG_BIN") or shutil.which("cerag")
    if not b:
        raise RuntimeError("the B1 profile needs the cerag binary: set CERAG_BIN or put cerag on the PATH")
    return str(Path(b).expanduser().absolute())


def resolve(cerag: str | None) -> str:
    """An explicit binary path made absolute, or [`binary`] when none is given."""
    return str(Path(cerag).expanduser().absolute()) if cerag else binary()


def operation(name: str) -> str:
    """`mcp__cerag__cerag_open`, `cerag_open` and `open` all name the operation `open`."""
    name = name.rsplit("__", 1)[-1]
    return name[len(NAMESPACE):] if name.startswith(NAMESPACE) else name


def ensure_index(workspace: Path, home: Path, cerag: str | None = None) -> float:
    """Indexes `workspace` into `home` once. Returns the seconds it took (0 when already indexed)."""
    marker = home / "indexed" / (workspace.resolve().as_posix().replace("/", "_") + ".done")
    with _index_lock:
        if marker.exists():
            return 0.0
        start = time.time()
        env = {**os.environ, "CERAG_HOME": str(home), "CERAG_NO_DAEMON": "1"}
        env.pop("OTEL_EXPORTER_OTLP_ENDPOINT", None)
        p = subprocess.run([resolve(cerag), "index", str(workspace)], env=env, capture_output=True, text=True,
                           timeout=3600)
        if p.returncode != 0:
            raise RuntimeError(f"cerag index failed: {p.stderr.strip()[-1000:]}")
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("")
        return time.time() - start


def server_command(workspace: Path, cerag: str | None = None, profile: str = "core") -> list[str]:
    return [resolve(cerag), "mcp", "--no-daemon", "--profile", profile, "--repo", str(workspace)]


def server_env(home: Path, record: Path | None = None, tag: str | None = None) -> dict[str, str]:
    """The server's environment. With `record`, the server writes its tool events, decision records, spans,
    metrics and tool cassette into that run bundle (BP-57)."""
    env = {"CERAG_HOME": str(home), "CERAG_NO_DAEMON": "1"}
    if record is not None:
        env["CERAG_RECORD"] = str(Path(record).resolve())
        if tag:
            env["CERAG_RECORD_TAG"] = tag
    return env


def build_info(cerag: str | None = None) -> dict[str, Any]:
    """What identifies the `cerag` build: version, tools version and tool-manifest hash."""
    try:
        p = subprocess.run([resolve(cerag), "debug", "info", "--json"], capture_output=True, text=True, timeout=30)
        return json.loads(p.stdout) if p.returncode == 0 else {}
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError):
        return {}


class McpSession:
    """A minimal MCP client over stdio (revision 2025-11-25): initialize, tools/list, tools/call."""

    def __init__(self, command: list[str], env: dict[str, str], cwd: Path | None = None):
        full_env = {**os.environ, **env}
        full_env.pop("OTEL_EXPORTER_OTLP_ENDPOINT", None)
        self.proc = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, cwd=cwd, env=full_env)
        self._id = 0
        self._lock = threading.Lock()
        self.request("initialize", {"protocolVersion": PROTOCOL, "capabilities": {},
                                    "clientInfo": {"name": "cerag-eval", "version": "1"}})
        self._send({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def _send(self, msg: dict[str, Any]) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(json.dumps(msg) + "\n")
        self.proc.stdin.flush()

    def request(self, method: str, params: dict[str, Any]) -> dict[str, Any]:
        with self._lock:
            self._id += 1
            self._send({"jsonrpc": "2.0", "id": self._id, "method": method, "params": params})
            assert self.proc.stdout is not None
            while True:
                line = self.proc.stdout.readline()
                if not line:
                    raise RuntimeError("cerag mcp exited")
                msg = json.loads(line)
                if msg.get("id") == self._id:
                    if "error" in msg:
                        raise RuntimeError(f"MCP error: {msg['error']}")
                    return msg["result"]

    def tools(self) -> list[dict[str, Any]]:
        return self.request("tools/list", {})["tools"]

    def call(self, name: str, arguments: dict[str, Any]) -> tuple[str, bool]:
        """The text an agent sees, and whether the call succeeded."""
        r = self.request("tools/call", {"name": name, "arguments": arguments})
        text = "\n".join(c.get("text", "") for c in r.get("content", []) if c.get("type") == "text")
        return text, not r.get("isError", False)

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        try:
            self.proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        if self.proc.stdout:
            self.proc.stdout.close()


def anthropic_tools(mcp_tools: list[dict[str, Any]], descriptions: dict[str, str] | None = None) -> list[dict[str, Any]]:
    """MCP tool definitions as Messages API tools. `descriptions` overrides descriptions by operation, for
    description tuning (TOOL-002) before the pinned manifest changes."""
    out = []
    for t in mcp_tools:
        desc = (descriptions or {}).get(operation(t["name"]), t.get("description", ""))
        out.append({"name": t["name"], "description": desc, "input_schema": t.get("inputSchema", {"type": "object"})})
    return out


def manifest_tools(manifest: Path, profile: str = "core") -> list[dict[str, Any]]:
    """Tool definitions from the pinned manifest (`docs/tools/manifest.json`), in MCP form."""
    m = json.loads(manifest.read_text())
    return [t for t in m["tools"] if profile in t.get("profiles", [profile])]


class CeragExecutor:
    """The in-house harness's executor for B1: CERAG's core tools over MCP."""

    writable = False

    def __init__(self, workspace: Path, home: Path, cerag: str | None = None,
                 descriptions: dict[str, str] | None = None, record: Path | None = None, tag: str | None = None):
        self.root = workspace.resolve()
        self.session = McpSession(server_command(self.root, cerag), server_env(home, record, tag), cwd=self.root)
        self._defs = anthropic_tools(self.session.tools(), descriptions)

    def tool_defs(self) -> list[dict[str, Any]]:
        return self._defs

    def dispatch(self, name: str, args: dict[str, Any]) -> tuple[str, bool]:
        return self.session.call(name, args)

    def close(self) -> None:
        self.session.close()


def target_path(target: str) -> str:
    """The file a CERAG `open` target names: `path`, `path:A-B`, `path:A-B@sha` or `path#Symbol`."""
    t = target.split("@", 1)[0].split("#", 1)[0]
    head, sep, tail = t.rpartition(":")
    if sep and tail.replace("-", "").isdigit():
        return head
    return t


def mcp_config(workspace: Path, home: Path, cerag: str | None = None, record: Path | None = None) -> dict[str, Any]:
    """An MCP client configuration with CERAG as its only server (Claude Code's `--mcp-config`)."""
    cmd = server_command(workspace, cerag)
    return {"mcpServers": {"cerag": {"command": cmd[0], "args": cmd[1:], "env": server_env(home, record)}}}


def codex_overrides(workspace: Path, home: Path, cerag: str | None = None, record: Path | None = None) -> list[str]:
    """`codex exec -c` overrides that add CERAG as an MCP server."""
    cmd = server_command(workspace, cerag)
    env = ", ".join(f"{k} = {json.dumps(v)}" for k, v in server_env(home, record).items())
    return ["-c", f"mcp_servers.cerag.command={json.dumps(cmd[0])}",
            "-c", f"mcp_servers.cerag.args={json.dumps(cmd[1:])}",
            "-c", f"mcp_servers.cerag.env={{{env}}}"]
