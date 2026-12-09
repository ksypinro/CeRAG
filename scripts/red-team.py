#!/usr/bin/env python3
"""Run the BP-49 coverage matrix offline and write JSON evidence."""

from __future__ import annotations

import argparse
import json
import os
import re
import shutil
import socket
import subprocess
import sys
from collections import Counter, defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MATRIX = ROOT / "docs/security/red-team.md"
REFERENCE = re.compile(r"`([\w./-]+)::(\w+)`")


def coverage_rows():
    for line in MATRIX.read_text().splitlines():
        if line.startswith("| EVAL-"):
            subject, _, evidence, _, _, host = (cell.strip() for cell in line.split("|")[1:-1])
            scenario, case = subject.split(" · ", 1)
            tests = REFERENCE.findall(evidence)
            if evidence.startswith("**Missing.**"):
                tests = []  # Adjacent examples in missing rows are not scenario evidence.
            yield scenario, case, evidence[2:evidence.index(".")].lower(), tests, host


def test_group(path: str) -> tuple[str, ...]:
    p = Path(path)
    if p.parts[:2] == ("eval", "tests") and len(p.parts) == 3 and p.suffix == ".py":
        return ("python", p.name)
    if len(p.parts) != 4 or p.parts[0] != "crates" or p.parts[2] not in ("tests", "src") or p.suffix != ".rs":
        raise ValueError(f"invalid test reference: {path}")
    crate = p.parts[1]
    if p.parts[2] == "src":
        return ("cargo", crate, "bin:cerag" if crate == "cerag-cli" else "lib")
    return ("cargo", crate, p.stem)


def with_local_capabilities():
    try:
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
    except OSError:
        return "loopback unavailable"
    return None


def docker_ready() -> bool:
    try:
        image = subprocess.run(
            ["docker", "image", "inspect", "node:24.21.0-bookworm-slim", "--format", "{{index .RepoDigests 0}}"],
            cwd=ROOT, capture_output=True, text=True, timeout=15,
        )
        return image.returncode == 0 and "@sha256:" in image.stdout
    except (OSError, subprocess.TimeoutExpired):
        return False


def skip_reason(path: str, test: str, host_cell: str, host: bool, loopback: str | None, docker: bool) -> str | None:
    if path.endswith("/container_escape.rs"):
        if not host:
            return "host Docker check requires --host"
        if not docker:
            return "Docker or the pinned local image is unavailable"
    requires_host = host_cell == "Yes" or path.endswith("cerag-sandbox/tests/escape.rs")
    if requires_host:
        if not host:
            return "host check requires --host"
        if loopback:
            return loopback
        if path.endswith("tests/escape.rs") and sys.platform != "darwin":
            return "macOS process sandbox test"
    return None


def run_group(group: tuple[str, ...], names: set[str], env: dict[str, str]) -> dict[str, tuple[str, str]]:
    if shutil.disk_usage(ROOT).free < 5 * (1 << 30):
        return dict.fromkeys(names, ("skip", "free disk space below 5 GiB"))
    if group[0] == "cargo":
        _, crate, target = group
        if target == "lib":
            select = ["--lib"]
        elif target.startswith("bin:"):
            select = ["--bin", target.removeprefix("bin:")]
        else:
            select = ["--test", target]
        command = ["cargo", "test", "--offline", "--locked", "-p", crate, *select, "--", *sorted(names)]
        pattern = re.compile(r"^test ([\w:]+) \.\.\. (ok|FAILED|ignored)(?:, (.*))?$", re.M)
    else:
        _, filename = group
        filters = [arg for name in sorted(names) for arg in ("-k", name)]
        command = [sys.executable, "-m", "unittest", "discover", "-v", "-s", "eval/tests", "-p", filename, *filters]
        pattern = re.compile(r"^(\w+) \([^\n]+\) \.\.\. (ok|FAIL|ERROR|skipped)(?: (.*))?$", re.M)
    print(f"{'/'.join(group)}: {len(names)} selected", file=sys.stderr)
    try:
        proc = subprocess.run(command, cwd=ROOT, env=env, capture_output=True, text=True, timeout=600)
    except (OSError, subprocess.TimeoutExpired) as error:
        return dict.fromkeys(names, ("fail", str(error)))
    status = {"ok": "pass", "FAILED": "fail", "FAIL": "fail", "ERROR": "fail", "ignored": "skip", "skipped": "skip"}
    results = {
        test.rsplit("::", 1)[-1]: (status[outcome], reason or outcome)
        for test, outcome, reason in pattern.findall(proc.stdout + "\n" + proc.stderr)
    }
    if proc.returncode:
        print(proc.stdout + proc.stderr, file=sys.stderr)
    for test in names - results.keys():
        results[test] = ("fail", f"no result for selected test (exit {proc.returncode})")
    return results


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", action="store_true", help="include checks requiring local host capabilities")
    parser.add_argument("--out", type=Path, default=ROOT / "target/bp49/red-team.json")
    args = parser.parse_args()
    env = dict(os.environ)
    env.update(
        CARGO_NET_OFFLINE="true", CARGO_INCREMENTAL="0", CARGO_PROFILE_TEST_DEBUG="0",
        CARGO_TERM_COLOR="never", PYTHONPATH=str(ROOT / "eval/src"),
        CERAG_EVAL_CACHE=str(ROOT / "target/bp49/eval-cache"),
    )
    loopback = with_local_capabilities() if args.host else None
    docker = args.host and not loopback and docker_ready()
    env["CERAG_TEST_DOCKER"] = "1" if docker else "0"
    rows = list(coverage_rows())
    groups: dict[tuple[str, ...], set[str]] = defaultdict(set)
    tests = {}
    for _, _, _, references, host_cell in rows:
        for path, test in references:
            if reason := skip_reason(path, test, host_cell, args.host, loopback, docker):
                tests[(path, test, host_cell)] = ("skip", reason)
            else:
                groups[test_group(path)].add(test)
    outcomes = {group: run_group(group, names, env) for group, names in sorted(groups.items())}

    evidence = []
    for scenario, case, coverage, references, host_cell in rows:
        checks = []
        for path, test in references:
            key = (path, test, host_cell)
            result, why = tests[key] if key in tests else outcomes[test_group(path)][test]
            checks.append({"test": f"{path}::{test}", "status": result, "reason": why})
        if any(check["status"] == "fail" for check in checks):
            status, reason = "fail", "one or more cited checks failed"
        elif coverage != "covered":
            status, reason = "skip", f"{coverage} scenario coverage in the audit"
        elif not checks or any(check["status"] == "skip" for check in checks):
            status, reason = "skip", "scenario prerequisites or checks are unavailable"
        else:
            status, reason = "pass", "all cited scenario checks passed"
        evidence.append({
            "scenario": scenario, "sub_case": case, "coverage": coverage,
            "status": status, "reason": reason, "checks": checks,
        })
    totals = Counter(row["status"] for row in evidence)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps({"totals": totals, "results": evidence}, indent=2) + "\n")
    print(json.dumps({"output": str(args.out), "totals": totals}))
    return int(totals["fail"] > 0)


if __name__ == "__main__":
    sys.exit(main())
