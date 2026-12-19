"""Repository mirrors and task workspaces.

A workspace is the repository's tree at the task's base commit, with a fresh Git history that holds
only that one snapshot. Later commits, including the fix, are never present, so an agent cannot read
the answer from history (EVAL-015, EVAL-071).
"""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

CACHE = Path(os.environ.get("CERAG_EVAL_CACHE", Path.home() / ".cache" / "cerag-eval"))
_SAFE = re.compile(r"[^A-Za-z0-9._-]+")


class GitError(RuntimeError):
    pass


def git(*args: str, cwd: str | Path | None = None, input: bytes | None = None) -> bytes:
    # GIT_NO_LAZY_FETCH: a partial clone never fetches missing objects behind the harness's back.
    env = {**os.environ, "GIT_TERMINAL_PROMPT": "0", "GIT_CONFIG_NOSYSTEM": "1", "GIT_NO_LAZY_FETCH": "1"}
    # Never run hooks, filters or fsmonitor from task repositories.
    hardened = ["-c", "core.hooksPath=/dev/null", "-c", "core.fsmonitor=false",
                "-c", "protocol.file.allow=user", "-c", "submodule.recurse=false"]
    p = subprocess.run(["git", *hardened, *args], cwd=cwd, input=input, capture_output=True, env=env)
    if p.returncode != 0:
        raise GitError(f"git {' '.join(args)} failed: {p.stderr.decode(errors='replace').strip()}")
    return p.stdout


def repo_url(repo: str) -> str:
    """`github.com/owner/name` or a local path or URL."""
    if repo.startswith(("http://", "https://", "git@", "/", "file://")) or Path(repo).exists():
        return repo
    return f"https://{repo}.git"


def local_clone(repo: str) -> Path | None:
    """A local clone that stands in for `repo`, from CERAG_EVAL_LOCAL_REPOS (a directory of clones named
    after the repository, as `eval/data/swebench/repos/`). Snapshots are then read from it with lazy
    fetching off, so a run downloads nothing (BP-58)."""
    root = os.environ.get("CERAG_EVAL_LOCAL_REPOS")
    if not root:
        return None
    path = Path(root) / repo.rstrip("/").removesuffix(".git").split("/")[-1]
    return path if (path / ".git").exists() or (path / "HEAD").exists() else None


def mirror(repo: str, cache: Path = CACHE) -> Path:
    """A bare mirror of the repository in the cache, fetched if it already exists; or the local clone
    named by CERAG_EVAL_LOCAL_REPOS, used as it is."""
    local = local_clone(repo)
    if local is not None:
        return local
    dest = cache / "repos" / (_SAFE.sub("_", repo).strip("_") + ".git")
    if dest.exists():
        git("fetch", "--quiet", "--prune", "origin", "+refs/heads/*:refs/heads/*", cwd=dest)
    else:
        dest.parent.mkdir(parents=True, exist_ok=True)
        git("clone", "--quiet", "--mirror", repo_url(repo), str(dest))
    return dest


def snapshot(mirror_path: Path, commit: str, dest: Path) -> Path:
    """Writes the tree at `commit` into `dest` with a one-commit history."""
    if dest.exists():
        shutil.rmtree(dest)
    dest.mkdir(parents=True)
    archive = git("archive", "--format=tar", commit, cwd=mirror_path)
    with tempfile.TemporaryFile() as tmp:
        tmp.write(archive)
        tmp.seek(0)
        with tarfile.open(fileobj=tmp) as tar:
            tar.extractall(dest, filter="data")
    git("init", "--quiet", "-b", "main", cwd=dest)
    git("add", "-A", cwd=dest)
    git("-c", "user.name=cerag-eval", "-c", "user.email=eval@cerag.invalid", "commit", "--quiet",
        "--allow-empty", "-m", f"snapshot of {commit}", cwd=dest)
    return dest


def diff(mirror_path: Path, base: str, head: str) -> str:
    return git("diff", "--no-color", "--no-ext-diff", base, head, cwd=mirror_path).decode(errors="replace")


def workspace_diff(workspace: Path) -> str:
    """Changes an agent made in a workspace, including new files."""
    git("add", "-A", cwd=workspace)
    return git("diff", "--cached", "--no-color", "--no-ext-diff", "HEAD", cwd=workspace).decode(errors="replace")


def apply_patch(workspace: Path, patch: str) -> None:
    if patch.strip():
        git("apply", "--whitespace=nowarn", "-", cwd=workspace, input=patch.encode())
