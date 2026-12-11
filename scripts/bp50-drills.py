#!/usr/bin/env python3
"""Run the BP-50 local drills and retain the commands, timings and test evidence."""

import argparse
from datetime import datetime, timezone
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
GROUPS = ("load", "large-repo", "chaos", "rollback", "recovery", "kill-switch", "mcp", "postgres")
ONE_TEST_PASSED = re.compile(rb"^test result: ok\. 1 passed; 0 failed;", re.MULTILINE)


class Report:
    def __init__(self, out):
        self.out = out
        self.summary = out / "summary.txt"
        self.incomplete = False
        self.failed = False

    def line(self, message):
        print(message, flush=True)
        with self.summary.open("a", encoding="utf-8") as summary:
            summary.write(message + "\n")

    def skip(self, name, why, *, required=True):
        self.incomplete |= required
        self.line(f"SKIP {name}: {why}")

    def command(self, name, args, *, env=None, test=False):
        log = self.out / f"{name}.log"
        started = time.monotonic()
        print(f"Running {name} ({log})", flush=True)
        with log.open("wb") as output:
            output.write(f"$ {shlex.join(args)}\n".encode())
            output.flush()
            try:
                result = subprocess.run(args, cwd=ROOT, env=env, stdout=output, stderr=subprocess.STDOUT)
            except OSError as error:
                output.write(f"{error}\n".encode())
                code = 127
            else:
                code = result.returncode
        elapsed = time.monotonic() - started
        passed = code == 0 and (not test or ONE_TEST_PASSED.search(log.read_bytes()) is not None)
        self.failed |= not passed
        info = ""
        if not passed:
            reason = f"exit {code}" if code else "the selected test did not report one pass"
            info = f" ({reason}; see {log.name})"
        self.line(f"{'PASS' if passed else 'FAIL'} {name}: {elapsed:.2f}s{info}")
        return passed

    def rust(self, name, package, target, test, *, ignored=False, release=False, **variables):
        args = ["cargo", "test", "--locked", "--offline", "-p", f"cerag-{package}", "--test", target]
        if release:
            args.append("--release")
        args.extend([test, "--", "--exact", "--nocapture"])
        if ignored:
            args.append("--ignored")
        return self.command(name, args, env={**os.environ, **variables}, test=True)


def loopback_error():
    try:
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
    except OSError as error:
        return f"loopback sockets unavailable ({error})"
    return None


def postgres(report):
    if shutil.which("docker") is None:
        report.skip("postgres", "Docker CLI is unavailable")
        return

    # Use a local daemon and an already available image. Keep test data in a unique Compose project.
    try:
        endpoint = os.environ.get("DOCKER_HOST") or subprocess.check_output(
            ["docker", "context", "inspect", "--format", '{{(index .Endpoints "docker").Host}}'],
            text=True, stderr=subprocess.STDOUT,
        ).strip()
        if not endpoint.startswith("unix://"):
            report.skip("postgres", f"a local Unix socket is required, found {endpoint!r}")
            return
        docker = ["docker", "--host", endpoint]
        subprocess.check_output([*docker, "info", "--format", "{{.ServerVersion}}"], stderr=subprocess.STDOUT)
        subprocess.check_output([*docker, "image", "inspect", "postgres:17-alpine"], stderr=subprocess.STDOUT)
    except subprocess.CalledProcessError as error:
        detail = error.output.decode(errors="replace") if isinstance(error.output, bytes) else error.output
        report.skip("postgres", detail.strip().splitlines()[0] if detail.strip() else str(error))
        return

    project = f"cerag-bp50-{report.out.name}"
    ports = report.out / "postgres-ports.yaml"
    ports.write_text('services:\n  postgres:\n    ports: !override\n      - "127.0.0.1::5432"\n', encoding="utf-8")
    compose = [*docker, "compose", "-p", project, "-f", "deploy/compose/compose.yaml", "-f", str(ports)]
    try:
        if not report.command("postgres-start", [*compose, "up", "-d", "--wait", "--pull", "never", "postgres"]):
            return
        if not report.command("postgres-port", [*compose, "port", "postgres", "5432"]):
            return
        address = (report.out / "postgres-port.log").read_text(encoding="utf-8").splitlines()[-1]
        host, _, port = address.rpartition(":")
        if host != "127.0.0.1" or not port.isdecimal():
            report.failed = True
            report.line(f"FAIL postgres-port: expected a disposable loopback port, got {address!r}")
            return
        pg = f"host={host} port={port} user=cerag password=cerag dbname=cerag sslmode=disable"
        ready = report.rust("postgres-catalogue", "server", "pg_conformance", "seed_bp50_recovery_catalogue",
                            ignored=True, CERAG_TEST_POSTGRES=pg)
        report.rust("postgres-tenant-rollback", "server", "pg_conformance", "pg_rollback_across_a_tenant",
                    CERAG_TEST_POSTGRES=pg)
        if ready:
            seed = (report.out / "postgres-catalogue.log").read_text(encoding="utf-8")
            schema = re.search(r"^BP-50 recovery schema: (cerag_t_[a-f0-9]{20})$", seed, re.MULTILINE)
            if schema is None:
                report.failed = True
                report.line("FAIL postgres-pitr: fixture did not identify its seeded tenant schema")
                return
            env = {**os.environ, "DOCKER_HOST": endpoint}
            env.pop("DOCKER_CONTEXT", None)
            report.command("postgres-pitr", ["sh", "deploy/compose/pitr-drill.sh", project, schema[1]], env=env)
        else:
            report.skip("postgres-pitr", "catalogue initialization failed")
    finally:
        report.command("postgres-cleanup", [*compose, "down", "--volumes"])


def run(args, report):
    selected = dict.fromkeys(args.only or GROUPS)
    socket_error = loopback_error()
    for group in selected:
        if group == "load":
            if args.full:
                report.rust("twice-peak-one-hour", "server", "fleet", "sustain_twice_peak_for_one_hour",
                            ignored=True, release=True)
            else:
                report.rust("load-smoke", "server", "fleet", "a_synthetic_fleet_serves_a_mixed_load")
                report.skip("twice-peak-one-hour", "select --full for the one-hour load drill", required=False)
        elif group == "large-repo":
            if socket_error:
                report.skip("git-burst", socket_error)
                continue
            report.rust("class-l-git-burst" if args.full else "git-burst-smoke", "server", "operations",
                        "a_git_monorepo_catches_up_after_a_tenfold_commit_burst", ignored=True,
                        release=args.full, CERAG_BP50_CLASS_L="1" if args.full else "0")
        elif group == "chaos":
            if socket_error:
                report.skip("indexer-pause-and-webhook-loss", socket_error)
            else:
                report.rust("indexer-pause", "server", "operations",
                            "a_paused_repository_raises_freshness_alarms_within_the_thresholds_and_recovers")
                report.rust("lost-webhook", "server", "pipeline", "duplicates_reordering_and_gaps_are_harmless")
            report.rust("embedding-timeout", "tools", "dense", "embedding_timeout_reports_lexical_degradation_and_recovers")
            report.rust("segment-corruption", "catalog", "operations", "the_audit_sampler_finds_corruption")
        elif group == "rollback":
            report.rust("rollback-and-interrupted-publish", "cli", "index", "index_rollback_and_a_killed_publish")
            report.rust("revert-merged-agent-edit", "cli", "agent_run", "a_merged_agent_checkpoint_can_be_reverted_locally")
        elif group == "recovery":
            if socket_error:
                report.skip("catalogue-restore-and-git-rebuild", socket_error)
            else:
                report.rust("catalogue-restore-and-git-rebuild", "server", "object_store",
                            "an_index_is_built_into_object_storage_and_restored_into_a_fresh_environment")
        elif group == "kill-switch":
            report.rust("tenant-kill-switch", "cli", "agent_run", "kill_switch_is_observed_by_an_admitted_run_in_under_a_minute")
        elif group == "mcp":
            report.rust("mcp-minimum-stdio", "mcp", "conformance", "revision_2025_11_25_handshake_and_tools")
            report.rust("mcp-target-stdio", "mcp", "conformance", "revision_2026_07_28_is_stateless")
            if socket_error:
                report.skip("mcp-both-revisions-http", socket_error)
            else:
                report.rust("mcp-both-revisions-http", "mcp", "http", "both_revisions_use_the_same_stateless_http_server")
        elif args.postgres or args.only:
            postgres(report)
        else:
            report.skip("postgres", "select --postgres for tenant rollback and point-in-time recovery", required=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--full", action="store_true", help="run sustained load and class L fixtures")
    parser.add_argument("--postgres", action="store_true", help="exercise disposable local Postgres")
    parser.add_argument("--only", action="append", choices=GROUPS, help="select a group (repeatable)")
    args = parser.parse_args()
    homebrew_rustup = Path("/opt/homebrew/opt/rustup/bin")
    if homebrew_rustup.is_dir():
        os.environ["PATH"] = f"{homebrew_rustup}{os.pathsep}{os.environ['PATH']}"
    logs = ROOT / "target" / "bp50"
    logs.mkdir(parents=True, exist_ok=True)
    # mkdtemp uses '_' in names, which Docker accepts in project names.
    report = Report(Path(tempfile.mkdtemp(prefix="drill-", dir=logs)))
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    dirty = subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT, text=True).strip()
    report.line(f"BP-50 local {'full-size' if args.full else 'smoke'} drills at {datetime.now(timezone.utc).isoformat()}")
    report.line(f"Revision {revision}{' (working tree changes)' if dirty else ''}")
    report.line(f"Evidence: {report.out}")
    run(args, report)
    return 1 if report.failed else 2 if report.incomplete else 0


if __name__ == "__main__":
    raise SystemExit(main())
