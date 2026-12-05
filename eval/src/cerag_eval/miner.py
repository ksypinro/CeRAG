"""Mines task candidates from merged pull requests (BP-04, EVAL-010, EVAL-011).

A candidate is a merged pull request after a cutoff date that closes an issue and changes at least one
test file. From each candidate we derive:

- a T6 code-change candidate (validated later by running tests, see `env.validate_t6`);
- a T1 localisation task: given the issue text, find the code that had to change. Its gold context is
  the changed line ranges of non-test files at the base commit.

Pull requests are read through the GitHub CLI (`gh api graphql`), so no token handling is needed here.
"""

from __future__ import annotations

import json
import re
import subprocess
from dataclasses import dataclass
from typing import Any, Iterator

TEST_PATH = re.compile(
    r"(^|/)(tests?|__tests__|spec|specs|testing)/|(^|/)test_[^/]+$|_test\.[a-z]+$|\.(test|spec)\.[a-z]+$|"
    r"(^|/)src/test/|Tests?\.(cs|java|kt)$"
)
_HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+\d+(?:,\d+)? @@")

QUERY = """
query($owner: String!, $name: String!, $cursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequests(states: MERGED, first: 50, after: $cursor, orderBy: {field: UPDATED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        number title body mergedAt url
        mergeCommit { oid parents(first: 2) { nodes { oid } } }
        closingIssuesReferences(first: 3) { nodes { number title body url } }
        files(first: 100) { nodes { path additions deletions } }
      }
    }
  }
}
"""


def is_test_path(path: str) -> bool:
    return bool(TEST_PATH.search(path))


@dataclass
class Candidate:
    repo: str
    number: int
    url: str
    merged_at: str
    base_commit: str
    merge_commit: str
    issue_title: str
    issue_body: str
    issue_url: str
    files: list[str]
    test_files: list[str]

    def to_dict(self) -> dict[str, Any]:
        return self.__dict__.copy()


def _gh_graphql(owner: str, name: str, cursor: str | None) -> dict[str, Any]:
    args = ["gh", "api", "graphql", "-f", f"query={QUERY}", "-F", f"owner={owner}", "-F", f"name={name}"]
    if cursor:
        args += ["-F", f"cursor={cursor}"]
    p = subprocess.run(args, capture_output=True, text=True)
    if p.returncode != 0:
        raise RuntimeError(f"gh api graphql failed: {p.stderr.strip()}")
    return json.loads(p.stdout)


def candidates_from_nodes(repo: str, nodes: list[dict[str, Any]], after: str) -> Iterator[Candidate]:
    for pr in nodes:
        if not pr.get("mergedAt") or pr["mergedAt"] < after or not pr.get("mergeCommit"):
            continue
        issues = pr.get("closingIssuesReferences", {}).get("nodes") or []
        if not issues:
            continue
        files = [f["path"] for f in pr.get("files", {}).get("nodes") or []]
        tests = [f for f in files if is_test_path(f)]
        if not tests or len(tests) == len(files):
            continue
        parents = pr["mergeCommit"]["parents"]["nodes"]
        if not parents:
            continue
        issue = issues[0]
        yield Candidate(repo=repo, number=pr["number"], url=pr["url"], merged_at=pr["mergedAt"],
                        base_commit=parents[0]["oid"], merge_commit=pr["mergeCommit"]["oid"],
                        issue_title=issue["title"], issue_body=issue.get("body") or "",
                        issue_url=issue["url"], files=files, test_files=tests)


def mine(repo: str, after: str, limit: int = 200, fetch=_gh_graphql) -> list[Candidate]:
    """Merged pull requests in `repo` (`github.com/owner/name`) merged after `after` (ISO date)."""
    owner, name = repo.removeprefix("github.com/").split("/", 1)
    out: list[Candidate] = []
    cursor = None
    while len(out) < limit:
        data = fetch(owner, name, cursor)
        prs = data["data"]["repository"]["pullRequests"]
        out.extend(candidates_from_nodes(repo, prs["nodes"], after))
        if not prs["pageInfo"]["hasNextPage"]:
            break
        # Ordered by update time, so stop once a whole page predates the cutoff.
        if all((n.get("mergedAt") or "") < after for n in prs["nodes"]):
            break
        cursor = prs["pageInfo"]["endCursor"]
    return out[:limit]


def changed_ranges(patch: str) -> dict[str, list[tuple[int, int]]]:
    """Line ranges on the old (base) side of each modified file in a unified diff."""
    out: dict[str, list[tuple[int, int]]] = {}
    path = None
    for line in patch.splitlines():
        if line.startswith("--- "):
            src = line[4:].strip()
            path = src[2:] if src.startswith("a/") else None
        elif line.startswith("@@") and path:
            m = _HUNK.match(line)
            if m:
                start, length = int(m.group(1)), int(m.group(2) or "1")
                if length == 0:  # pure insertion: point at the line before
                    start, length = max(start, 1), 1
                out.setdefault(path, []).append((start, start + length - 1))
    return out


def localisation_task(c: Candidate, patch: str, canary: str) -> dict[str, Any] | None:
    """A T1 task: find the code that must change to resolve the issue."""
    ranges = {p: r for p, r in changed_ranges(patch).items() if not is_test_path(p)}
    if not ranges:
        return None
    gold = [{"path": p, "start_line": a, "end_line": b} for p, rs in sorted(ranges.items()) for a, b in rs]
    return {
        "id": f"t1-{c.repo.split('/')[-1]}-{c.number}",
        "class": "T1",
        "repo": c.repo,
        "base_commit": c.base_commit,
        "task": (f"Find the code that must change to resolve this issue.\n\n"
                 f"Issue: {c.issue_title}\n\n{c.issue_body}").strip(),
        "gold_context": gold,
        "created_from": {"pull_request": c.number, "url": c.url, "merged_at": c.merged_at,
                         "merge_commit": c.merge_commit},
        "strata": {"difficulty": "single-file" if len(ranges) == 1 else "multi-file"},
        "canary": canary,
    }


def split_patch(patch: str) -> tuple[str, str]:
    """Splits a unified diff into (code changes, test changes) by file."""
    code, tests = [], []
    current: list[str] = []
    target = code

    def flush():
        if current:
            target.extend(current)

    for line in patch.splitlines(keepends=True):
        if line.startswith("diff --git "):
            flush()
            current = []
            parts = line.split()
            path = parts[2][2:] if len(parts) >= 3 and parts[2].startswith("a/") else ""
            target = tests if is_test_path(path) else code
        current.append(line)
    flush()
    return "".join(code), "".join(tests)


def trace_regression_task(cluster: str, repo: str, review: dict[str, Any], reviewer: str) -> dict[str, Any]:
    """Create a T1 regression candidate from a human-audited trace cluster."""
    from .tasks import TaskRecord

    candidate = {
        "id": cluster,
        "class": "T1",
        "repo": repo,
        "base_commit": review["base_commit"],
        "task": review["task"],
        "gold_context": [{**location, "verified_by_human": True} for location in review["gold_context"]],
        "created_from": {"trace_cluster": cluster, "audit_id": review["audit_id"], "reviewer": reviewer},
    }
    return TaskRecord.from_dict(candidate).to_dict()
