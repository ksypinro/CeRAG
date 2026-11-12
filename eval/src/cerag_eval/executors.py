"""Where the in-house harness runs its tools.

- `LocalReadOnlyExecutor`: reads files and runs ripgrep in a local workspace. Nothing else. Used for
  T1 to T5, which never write (CON-002).
- `DockerExecutor`: runs commands inside a task container with the network closed. The only executor
  that may write or run repository code, used for T6.

All paths are resolved inside the workspace; anything that escapes it is refused.
"""

from __future__ import annotations

import re
import shlex
import shutil
import subprocess
from pathlib import Path

OUTPUT_CAP = 20_000


class ToolError(Exception):
    pass


def _inside(root: Path, rel: str) -> Path:
    p = (root / rel).resolve()
    if p != root and root not in p.parents:
        raise ToolError(f"path escapes the workspace: {rel}")
    return p


class LocalReadOnlyExecutor:
    writable = False

    def __init__(self, root: Path):
        self.root = root.resolve()

    def list_files(self, path: str = ".", limit: int = 400) -> str:
        base = _inside(self.root, path)
        if not base.is_dir():
            raise ToolError(f"not a directory: {path}")
        out = []
        for p in sorted(base.rglob("*")):
            if ".git" in p.relative_to(self.root).parts or not p.is_file():
                continue
            out.append(str(p.relative_to(self.root)))
            if len(out) >= limit:
                out.append(f"... truncated at {limit} files")
                break
        return "\n".join(out)

    def search(self, pattern: str, path: str = ".", max_count: int = 200) -> str:
        base = _inside(self.root, path)
        rg = shutil.which("rg")
        if rg:
            p = subprocess.run([rg, "--line-number", "--no-heading", "--color=never", "--max-columns=300",
                                "--glob", "!.git", "-e", pattern, path], cwd=self.root, capture_output=True,
                               text=True, timeout=60)
            if p.returncode not in (0, 1):
                raise ToolError(p.stderr.strip()[:500])
            lines = p.stdout.splitlines()
        else:
            lines = self._python_search(pattern, base, max_count + 1)
        if len(lines) > max_count:
            lines = lines[:max_count] + [f"... more matches truncated at {max_count}"]
        return "\n".join(lines) or "no matches"

    def _python_search(self, pattern: str, base: Path, limit: int) -> list[str]:
        """Fallback when ripgrep is not installed. Same output format, slower."""
        try:
            rx = re.compile(pattern)
        except re.error as e:
            raise ToolError(f"invalid pattern: {e}") from e
        files = [base] if base.is_file() else sorted(p for p in base.rglob("*") if p.is_file())
        out: list[str] = []
        for f in files:
            rel = f.relative_to(self.root)
            if ".git" in rel.parts:
                continue
            try:
                text = f.read_text(errors="strict")
            except (UnicodeDecodeError, OSError):
                continue
            for i, line in enumerate(text.splitlines(), start=1):
                if rx.search(line):
                    out.append(f"{rel}:{i}:{line[:300]}")
                    if len(out) >= limit:
                        return out
        return out

    def read_file(self, path: str, start_line: int = 1, end_line: int | None = None) -> str:
        p = _inside(self.root, path)
        if not p.is_file():
            raise ToolError(f"no such file: {path}")
        lines = p.read_text(errors="replace").splitlines()
        end = min(end_line or len(lines), len(lines), start_line + 499)
        body = "\n".join(f"{i}\t{lines[i - 1]}" for i in range(max(start_line, 1), end + 1))
        if end < len(lines):
            body += f"\n... file has {len(lines)} lines; read more with start_line={end + 1}"
        return body[:OUTPUT_CAP]

    def write_file(self, path: str, content: str) -> str:
        raise ToolError("this task is read-only")

    def run(self, command: str, timeout: int = 600) -> str:
        raise ToolError("this task is read-only; commands are not available")


class DockerExecutor(LocalReadOnlyExecutor):
    """Edits files in the workspace (mounted into the container) and runs commands in the container."""

    writable = True

    def __init__(self, root: Path, image: str):
        super().__init__(root)
        self.image = image

    def write_file(self, path: str, content: str) -> str:
        p = _inside(self.root, path)
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(content)
        return f"wrote {len(content.splitlines())} lines to {path}"

    def run(self, command: str, timeout: int = 600) -> str:
        p = subprocess.run(["docker", "run", "--rm", "--network", "none", "--memory", "4g", "--pids-limit", "512",
                            "-v", f"{self.root}:/repo", "-w", "/repo", self.image, "sh", "-c", command],
                           capture_output=True, text=True, timeout=timeout)
        out = (p.stdout + p.stderr)[-OUTPUT_CAP:]
        return f"exit code {p.returncode}\n{out}"


def describe(command: str) -> str:
    return " ".join(shlex.quote(c) for c in shlex.split(command))[:300]
