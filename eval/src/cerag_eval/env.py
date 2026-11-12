"""Task environments: containers that build and test a repository at a commit (BP-04).

Images are built from the task's `Environment` (base image plus install command) with the repository
copied in. Installation may use the network; tests always run with `--network none`. Test results are
read from JUnit XML.
"""

from __future__ import annotations

import hashlib
import shutil
import subprocess
import tempfile
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path

from .tasks import Environment


class EnvError(RuntimeError):
    pass


def _docker(*args: str, input: bytes | None = None, timeout: int | None = None) -> subprocess.CompletedProcess:
    return subprocess.run(["docker", *args], input=input, capture_output=True, timeout=timeout)


def image_tag(env: Environment, workspace: Path) -> str:
    h = hashlib.sha256()
    h.update(env.image.encode() + b"\0" + env.install.encode())
    for lock in sorted(workspace.glob("*lock*")) + sorted(workspace.glob("requirements*.txt")):
        if lock.is_file():
            h.update(lock.name.encode() + lock.read_bytes())
    return f"cerag-eval-env:{h.hexdigest()[:16]}"


def build_image(env: Environment, workspace: Path, timeout: int = 1800) -> str:
    """Builds (or reuses) an image with dependencies installed for this workspace."""
    tag = image_tag(env, workspace)
    if _docker("image", "inspect", tag).returncode == 0:
        return tag
    with tempfile.TemporaryDirectory() as ctx:
        ctxp = Path(ctx)
        shutil.copytree(workspace, ctxp / "repo", ignore=shutil.ignore_patterns(".git"))
        lines = [f"FROM {env.image}", "WORKDIR /repo", "COPY repo /repo"]
        if env.install:
            lines.append(f"RUN {env.install}")
        (ctxp / "Dockerfile").write_text("\n".join(lines) + "\n")
        p = _docker("build", "--quiet", "-t", tag, ctx, timeout=timeout)
        if p.returncode != 0:
            raise EnvError(f"image build failed:\n{p.stderr.decode(errors='replace')[-4000:]}")
    return tag


@dataclass
class TestRun:
    exit_code: int
    passed: set[str]
    failed: set[str]
    output_tail: str


def parse_junit(xml_text: str) -> tuple[set[str], set[str]]:
    """Passed and failed test IDs (`classname::name`) from JUnit XML."""
    passed, failed = set(), set()
    root = ET.fromstring(xml_text)
    for case in root.iter("testcase"):
        tid = f"{case.get('classname', '')}::{case.get('name', '')}".strip(":")
        if case.find("skipped") is not None:
            continue
        if case.find("failure") is not None or case.find("error") is not None:
            failed.add(tid)
        else:
            passed.add(tid)
    return passed, failed


def run_tests(tag: str, env: Environment, workspace: Path, tests: list[str] | None = None,
              timeout: int = 1800) -> TestRun:
    """Runs the environment's test command over `workspace` with the network closed."""
    selected = " ".join(tests or [])
    cmd = env.test.replace("{tests}", selected)
    script = f"set -o pipefail 2>/dev/null; cd /repo && ({cmd}) ; echo \"__EXIT=$?\"; cat {env.junit} > /tmp/out.xml 2>/dev/null; true"
    with tempfile.TemporaryDirectory() as out:
        name = f"cerag-eval-{hashlib.sha1(str(workspace).encode()).hexdigest()[:10]}"
        p = _docker("run", "--rm", "--name", name, "--network", "none", "--memory", "4g", "--pids-limit", "512",
                    "-v", f"{workspace}:/repo-src:ro", "-v", f"{out}:/out", tag, "sh", "-c",
                    f"rm -rf /repo/* && cp -a /repo-src/. /repo/ && rm -rf /repo/.git; {script}; cp /tmp/out.xml /out/ 2>/dev/null; true",
                    timeout=timeout)
        text = p.stdout.decode(errors="replace") + p.stderr.decode(errors="replace")
        code = 1
        for line in text.splitlines():
            if line.startswith("__EXIT="):
                code = int(line.split("=", 1)[1] or 1)
        junit = Path(out, "out.xml")
        passed, failed = parse_junit(junit.read_text()) if junit.exists() and junit.stat().st_size else (set(), set())
    return TestRun(exit_code=code, passed=passed, failed=failed, output_tail=text[-4000:])


def split_tests(base: TestRun, fixed: TestRun) -> tuple[list[str], list[str]]:
    """fail_to_pass: fail (or absent) at base and pass after the fix. pass_to_pass: pass in both."""
    f2p = sorted(t for t in fixed.passed if t in base.failed or t not in base.passed)
    p2p = sorted(t for t in fixed.passed if t in base.passed)
    return f2p, p2p
