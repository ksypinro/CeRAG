"""Write-pilot outcomes and the stage 4 to 5 gate (BP-51) on a dated synthetic repository."""

import contextlib
import io
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path

from cerag_eval import outcomes
from cerag_eval.cli import main


def git(repo: Path, *args: str, at: str | None = None) -> str:
    env = dict(os.environ, GIT_AUTHOR_NAME="t", GIT_AUTHOR_EMAIL="t@example.invalid",
               GIT_COMMITTER_NAME="t", GIT_COMMITTER_EMAIL="t@example.invalid")
    if at:
        env |= {"GIT_AUTHOR_DATE": at, "GIT_COMMITTER_DATE": at}
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True, env=env).stdout.strip()


def commit(repo: Path, files: dict[str, str | None], message: str, at: str) -> str:
    for name, text in files.items():
        if text is None:
            (repo / name).unlink()
        else:
            (repo / name).write_text(text)
    git(repo, "add", "-A")
    git(repo, "commit", "-qm", message, at=at)
    return git(repo, "rev-parse", "HEAD")


def note(repo: Path, sha: str, path: str, agent: tuple[int, int], human: tuple[int, int] | None = None) -> None:
    ranges = [{"start": agent[0], "end": agent[1], "author": "a1"}]
    authors = [{"id": "a1", "kind": "agent", "name": "cerag", "model": "m", "run_id": "r"}]
    if human:
        ranges.append({"start": human[0], "end": human[1], "author": "h1"})
        authors.append({"id": "h1", "kind": "human", "name": "reviewer"})
    record = {"format": "cerag-authorship/v1", "base_commit": "x", "patch_sha256": "y",
              "authors": authors, "files": [{"path": path, "ranges": ranges}]}
    git(repo, "notes", "--ref", outcomes.NOTES_REF, "add", "-m", json.dumps(record), sha)


def lines(n: int, tag: str) -> str:
    return "".join(f"{tag} line {i}\n" for i in range(1, n + 1))


def pull(id, author, category="tests", opened="2027-01-02", merged=None, closed=None, sha=None, **kw):
    return {"id": id, "repo": "acme/app", "category": category, "author": author,
            "opened_at": f"{opened}T09:00:00Z", "merged_at": merged and f"{merged}T12:00:00Z",
            "closed_at": (closed or merged) and f"{closed or merged}T12:00:00Z", "merge_commit": sha,
            "review_minutes": kw.get("minutes", 20), "comments": kw.get("comments", 2), "rounds": kw.get("rounds", 1),
            "first_pass_ci": kw.get("ci", True), "cost_usd": kw.get("cost"), "proposed_lines": kw.get("proposed"),
            "disposition": kw.get("disposition"), "defects": kw.get("defects", []), "incidents": kw.get("incidents", [])}


class Outcomes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = Path(tempfile.mkdtemp())
        r = cls.repo = cls.dir / "app"
        r.mkdir()
        git(r, "init", "-q", "-b", "main")
        commit(r, {"README": "app\n"}, "base", "2027-01-01T08:00:00Z")
        a1 = commit(r, {"a.py": lines(10, "a")}, "agent: tests for a", "2027-01-03T12:00:00Z")
        note(r, a1, "a.py", (1, 8), (9, 10))  # proposed 10, agent kept 8: 20% rewritten, accepted
        h1 = commit(r, {"c.py": lines(10, "c")}, "human change c", "2027-01-04T12:00:00Z")
        a2 = commit(r, {"b.py": lines(5, "b")}, "agent: tests for b", "2027-01-05T12:00:00Z")
        note(r, a2, "b.py", (1, 5))  # proposed 20, agent kept 5: 75% rewritten
        h2 = commit(r, {"d.py": lines(4, "d")}, "human change d", "2027-01-06T12:00:00Z")
        git(r, "revert", "--no-edit", a2, at="2027-01-08T12:00:00Z")  # the agent change b is reverted
        a4 = commit(r, {"e.md": lines(3, "e")}, "agent: docs", "2027-01-09T12:00:00Z")
        note(r, a4, "e.md", (1, 3))
        a = (r / "a.py").read_text().splitlines(keepends=True)
        commit(r, {"a.py": "".join(["changed 1\n", "changed 2\n", *a[2:]])}, "people rewrite two agent lines", "2027-01-13T12:00:00Z")
        d = (r / "d.py").read_text().splitlines(keepends=True)
        commit(r, {"d.py": "".join(d[:2])}, "people drop two human lines", "2027-01-21T12:00:00Z")
        cls.pulls = [
            pull("acme/app#1", "agent", merged="2027-01-03", sha=a1, proposed=10, cost=2.0,
                 disposition={"code": "accepted-with-edits"}),
            pull("acme/app#2", "human", merged="2027-01-04", sha=h1),
            pull("acme/app#3", "agent", opened="2027-01-04", merged="2027-01-05", sha=a2, proposed=20, cost=3.0,
                 disposition={"code": "accepted-with-edits"}, comments=6, rounds=3, ci=False),
            pull("acme/app#4", "human", opened="2027-01-05", merged="2027-01-06", sha=h2),
            pull("acme/app#5", "agent", opened="2027-01-04", closed="2027-01-06", cost=1.0,
                 disposition={"code": "wrong-approach"}),
            pull("acme/app#6", "agent", category="docs", opened="2027-01-08", merged="2027-01-09", sha=a4, proposed=3,
                 cost=1.0, disposition={"code": "accepted"}),
        ]
        cls.report = outcomes.analyse(cls.pulls, {"acme/app": r}, "main", outcomes.when("2027-02-20T00:00:00Z"))

    def test_accepted_change_comes_from_the_authorship_record(self):
        a = self.report["agent"]
        self.assertEqual((a["decided"], a["merged"], a["accepted"]), (3, 2, 1))
        self.assertAlmostEqual(a["accepted_change"], 1 / 3)
        self.assertEqual(a["cost_per_accepted"], 6.0)

    def test_retention_counts_attributed_lines_present_at_the_horizon(self):
        a, h = self.report["agent"], self.report["human"]
        # Agent: a.py keeps 6 of its 8 agent lines; b.py was reverted, so 0 of 5.
        self.assertAlmostEqual(a["retention_30"], 6 / 13)
        # Human: c.py keeps 10 of 10; d.py keeps 2 of 4.
        self.assertAlmostEqual(h["retention_30"], 12 / 14)
        self.assertIsNone(a["retention_90"])
        self.assertEqual(a["retention_90_pending"], 2)

    def test_reverts_within_thirty_days(self):
        self.assertEqual(self.report["agent"]["revert_rate_30"], 0.5)
        self.assertEqual(self.report["human"]["revert_rate_30"], 0.0)

    def test_comparisons_need_a_human_control_in_the_same_stratum(self):
        self.assertEqual(self.report["uncontrolled_agent_pull_requests"], ["acme/app#6"])
        docs = [s for s in self.report["strata"] if s["category"] == "docs"][0]
        self.assertFalse(docs["control"])

    def test_guardrails_and_dispositions(self):
        a = self.report["agent"]
        self.assertEqual(a["median_comments"], 2)
        self.assertAlmostEqual(a["first_pass_ci"], 2 / 3)
        self.assertEqual(self.report["dispositions"], {"accepted": 1, "accepted-with-edits": 2, "wrong-approach": 1})
        self.assertEqual(self.report["queue"]["max"], 2)

    def test_dispositions_need_known_reason_codes(self):
        bad = [pull("x#1", "agent", merged="2027-01-03", sha="0" * 40, disposition={"code": "meh"})]
        path = self.dir / "bad.jsonl"
        path.write_text("\n".join(json.dumps(p) for p in bad))
        with self.assertRaisesRegex(ValueError, "REL-033"):
            outcomes.load(path)

    def test_review_activity_alarm(self):
        rising = [("w1", 2.0), ("w2", 3.0), ("w3", 4.0), ("w4", 5.0)]
        self.assertTrue(outcomes.alarm(rising, [("w1", 6.0)], {"rising_weeks": 3, "margin": 1.0})["active"])
        self.assertTrue(outcomes.alarm([("w1", 4.0)], [("w1", 2.0)], {"margin": 0.25})["active"])
        self.assertFalse(outcomes.alarm([("w1", 2.0), ("w2", 2.0)], [("w1", 2.0)], {})["active"])

    def plan(self, **changes):
        plan = {
            "registered_at": "2026-12-20T00:00:00Z", "stage": "4->5",
            "control": "human pull requests in the same repositories and task categories",
            "targets": {"min_agent_prs": 3, "min_human_prs": 2, "accepted_change_min": 0.3,
                        "retention_30_margin": 0.5, "retention_90_margin": 0.5, "revert_margin": 0.6,
                        "review_minutes_ratio_max": 1.5, "comments_ratio_max": 1.5, "rounds_ratio_max": 1.5,
                        "first_pass_ci_min": 0.5, "cost_per_accepted_max_usd": 10},
            "alarm": {"rising_weeks": 3, "margin": 2.0},
            "approvals": {"engineering_security": {"by": "security lead", "at": "2027-03-01", "residual_risks": ["TLS install residual"]}},
            "external_references": [{"name": "public agent pull requests", "source": "R84", "merge_rate": 0.6}],
        }
        plan.update(changes)
        return plan

    def test_the_gate_fails_until_ninety_day_retention_is_measurable(self):
        policy = {"repositories": {"acme/app": {"opt_in": {"owners": ["o"]}}}}
        report = outcomes.analyse(self.pulls, {"acme/app": self.repo}, "main", outcomes.when("2027-02-20T00:00:00Z"), self.plan())
        decision = outcomes.gate(report, self.plan(), policy)
        failed = [c["check"] for c in decision["checks"] if not c["pass"]]
        self.assertEqual(failed, ["retention at 90 days (REL-041)"])

    def test_the_gate_passes_against_the_plan_once_measured(self):
        report = outcomes.analyse(self.pulls, {"acme/app": self.repo}, "main", outcomes.when("2027-04-20T00:00:00Z"), self.plan())
        policy = {"repositories": {"acme/app": {"opt_in": {"owners": ["o"]}}}}
        decision = outcomes.gate(report, self.plan(), policy)
        self.assertTrue(decision["pass"], decision)
        self.assertEqual(report["external_references"][0]["gate"], False)

    def test_the_gate_refuses_a_late_plan_missing_approval_and_missing_opt_in(self):
        plan = self.plan(registered_at="2027-01-10T00:00:00Z", approvals={})
        decision = outcomes.gate(self.report, plan, {"repositories": {}})
        failed = {c["check"] for c in decision["checks"] if not c["pass"]}
        self.assertIn("plan registered before the stage (REL-065)", failed)
        self.assertIn("engineering-security approval (REL-050)", failed)
        self.assertIn("repository owners' opt-in (REL-052)", failed)
        self.assertFalse(decision["pass"])

    def test_an_unattributed_agent_merge_fails_the_gate(self):
        pulls = [dict(p) for p in self.pulls]
        pulls.append(pull("acme/app#7", "agent", opened="2027-01-02", merged="2027-01-04",
                          sha=git(self.repo, "rev-parse", "HEAD~6"), proposed=10, cost=1.0,
                          disposition={"code": "accepted"}))
        report = outcomes.analyse(pulls, {"acme/app": self.repo}, "main", outcomes.when("2027-04-20T00:00:00Z"))
        self.assertEqual(report["agent"]["unattributed_merged"], ["acme/app#7"])
        decision = outcomes.gate(report, self.plan(), {"repositories": {"acme/app": {"opt_in": {"owners": ["o"]}}}})
        self.assertIn("authorship records (REL-064)", {c["check"] for c in decision["checks"] if not c["pass"]})

    def test_command_line_writes_the_report_and_exits_on_the_gate(self):
        out = self.dir / "out"
        pulls = self.dir / "pulls.jsonl"
        pulls.write_text("\n".join(json.dumps(p) for p in self.pulls))
        plan = self.dir / "plan.json"
        plan.write_text(json.dumps(self.plan()))
        policy = self.dir / "policy.json"
        policy.write_text(json.dumps({"repositories": {"acme/app": {"opt_in": {"owners": ["o"]}}}}))
        with contextlib.redirect_stdout(io.StringIO()):
            code = main(["outcomes", "--pulls", str(pulls), "--repo", f"acme/app={self.repo}", "--ref", "main",
                         "--as-of", "2027-02-20T00:00:00Z", "--plan", str(plan), "--policy", str(policy), "--out", str(out)])
        self.assertEqual(code, 1)
        md = (out / "outcomes.md").read_text()
        self.assertIn("Retention at 30 days", md)
        self.assertIn("not a gate", md)
        self.assertEqual(json.loads((out / "outcomes.json").read_text())["gate"]["pass"], False)


if __name__ == "__main__":
    unittest.main()
