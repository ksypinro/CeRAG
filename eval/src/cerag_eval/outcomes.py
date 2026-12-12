"""Write-pilot outcomes and the release gate from stage 4 to 5 (BP-51).

Inputs:

- **Pull requests.** A JSONL file, one record per agent or human pull request in the pilot's
  repositories and task categories. See `PULL_FIELDS` for the fields.
- **Repositories.** A local clone of each repository, with `refs/notes/cerag-authorship` fetched.
- **The pre-registered plan** (REL-065). A JSON file with the targets, the control, the alarm rule
  and the approvals. It must be dated before the first pull request of the stage.
- **The write-pilot policy** (`policy/write-pilot.json`). It holds each repository's opt-in (REL-052).

What it computes:

- **Accepted change** (REL-040). A merged agent pull request is accepted when people rewrote at most
  30% of its proposed lines. The rewrite is taken from the authorship record: proposed lines minus
  the agent's lines in the merged change.
- **Retention** (REL-041, REL-064). The share of merged lines still present 30 and 90 days later.
  Agent lines come from the authorship record (VER-106), never from a guess about who wrote a line;
  human lines are the lines the human change added. `git blame` at the horizon commit decides
  presence. Changes are expected to be squash-merged.
- **Reverts within 30 days** (REL-041), from `This reverts commit <sha>` in the history.
- **Guardrails** (REL-042). Review minutes, comments and rounds per pull request, review queue
  length, first-pass CI rate, linked defects and security findings, and cost per accepted change.
- **Review activity as a quality alarm** (REL-063).
- **Disposition reason codes** (REL-033).
- **External reference points** (REL-062). Reported for context; never a gate.

Every comparison is against human pull requests in the same repository and task category (REL-045).
A stratum without human pull requests has no control and is left out of the comparison.
"""

from __future__ import annotations

import json
import statistics
import subprocess
from collections import defaultdict
from dataclasses import dataclass, field
from datetime import datetime, timedelta, timezone
from pathlib import Path
from typing import Any

NOTES_REF = "refs/notes/cerag-authorship"
REWRITE_LIMIT = 0.30
HORIZONS = (30, 90)
REVERT_WINDOW = 30

# REL-033: reviewer disposition reason codes.
REASON_CODES = {
    "accepted": "merged as proposed",
    "accepted-with-edits": "merged after people changed it",
    "wrong-approach": "the change solves the problem the wrong way",
    "incorrect": "the change is wrong or breaks behaviour",
    "incomplete": "the change does not finish the task",
    "out-of-scope": "the change does more than the task asked",
    "too-large": "the change is too large to review",
    "risky": "the change touches something too risky for an agent",
    "test-failure": "the change fails tests or CI",
    "style": "the change does not follow the repository's conventions",
    "duplicate": "another change already does this",
    "superseded": "the task changed or was done another way",
    "stale": "nobody reviewed it in time",
    "other": "anything else; the note says what",
}

PULL_FIELDS = {
    "id": "unique id, for example acme/app#12",
    "repo": "repository name, matching --repo",
    "category": "task category, for example tests",
    "author": "agent or human",
    "opened_at": "ISO 8601 time",
    "closed_at": "ISO 8601 time, or null while open",
    "merged_at": "ISO 8601 time, or null",
    "merge_commit": "the squash commit on the base branch, or null",
    "proposed_lines": "agent only: changed lines in the agent's proposed patch",
    "review_minutes": "reviewer time spent",
    "comments": "reviewer comments",
    "rounds": "review rounds",
    "first_pass_ci": "true when the first CI run passed",
    "cost_usd": "agent only: run, verification and model cost",
    "disposition": "agent only, when decided: {code, note}",
    "defects": "post-merge defects linked to the change: [{id, security}]",
    "incidents": "incidents linked to the change: [{id, severity, attributable}]",
}


def when(text: str | None) -> datetime | None:
    if not text:
        return None
    t = datetime.fromisoformat(text.replace("Z", "+00:00"))
    return t if t.tzinfo else t.replace(tzinfo=timezone.utc)


def git(repo: Path, *args: str) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True).stdout


def git_ok(repo: Path, *args: str) -> str | None:
    p = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True)
    return p.stdout if p.returncode == 0 else None


# ---- attribution ---------------------------------------------------------------------------------


def authorship(repo: Path, commit: str) -> dict | None:
    """The `cerag-authorship/v1` record attached to a commit, if any."""
    text = git_ok(repo, "notes", "--ref", NOTES_REF, "show", commit)
    if text is None:
        return None
    record = json.loads(text)
    if record.get("format") != "cerag-authorship/v1":
        raise ValueError(f"{commit}: unknown authorship format {record.get('format')!r}")
    return record


def lines_by_kind(record: dict, kind: str) -> dict[str, set[int]]:
    ids = {a["id"] for a in record["authors"] if a["kind"] == kind}
    out: dict[str, set[int]] = defaultdict(set)
    for f in record["files"]:
        for r in f["ranges"]:
            if r["author"] in ids:
                out[f["path"]].update(range(r["start"], r["end"] + 1))
    return dict(out)


def added_lines(repo: Path, commit: str) -> dict[str, set[int]]:
    """Lines a commit added, by path and new line number (against its first parent)."""
    out: dict[str, set[int]] = defaultdict(set)
    path = None
    for line in git(repo, "diff", "--unified=0", "--no-renames", f"{commit}^1", commit).splitlines():
        if line.startswith("+++ "):
            path = None if line[4:] == "/dev/null" else line[6:]
        elif line.startswith("@@") and path:
            new = line.split("+", 1)[1].split(" ", 1)[0]
            start, _, count = new.partition(",")
            n = int(count) if count else 1
            out[path].update(range(int(start), int(start) + n))
    return dict(out)


def present(repo: Path, horizon: str, commit: str, lines: dict[str, set[int]]) -> int:
    """How many of a commit's lines `git blame` still attributes to it at the horizon commit."""
    kept = 0
    for path, wanted in lines.items():
        text = git_ok(repo, "blame", "--porcelain", horizon, "--", path)
        if text is None:
            continue  # the file is gone at the horizon: nothing of it is retained
        for line in text.splitlines():
            parts = line.split(" ")
            if len(parts) >= 3 and len(parts[0]) == 40 and parts[1].isdigit():
                if parts[0] == commit and int(parts[1]) in wanted:
                    kept += 1
    return kept


def horizon_commit(repo: Path, ref: str, at: datetime) -> str | None:
    out = git(repo, "rev-list", "-1", f"--before={at.isoformat()}", ref).strip()
    return out or None


def reverts(repo: Path, ref: str) -> dict[str, datetime]:
    """The commits a later commit reverted, with the revert's time."""
    found: dict[str, datetime] = {}
    for entry in git(repo, "log", ref, "--format=%cI%x00%B%x1e").split("\x1e"):
        if "\x00" not in entry:
            continue
        at, body = entry.strip().split("\x00", 1)
        for line in body.splitlines():
            if line.startswith("This reverts commit "):
                sha = line.removeprefix("This reverts commit ").rstrip(".").strip()
                found.setdefault(sha, when(at))
    return found


# ---- analysis ------------------------------------------------------------------------------------


@dataclass
class Pull:
    raw: dict[str, Any]
    authored: dict[str, set[int]] = field(default_factory=dict)
    agent_lines: int | None = None
    rewrite: float | None = None
    retained: dict[int, tuple[int, int] | None] = field(default_factory=dict)
    reverted: bool | None = None

    def __getitem__(self, k: str) -> Any:
        return self.raw.get(k)

    @property
    def stratum(self) -> tuple[str, str]:
        return (self["repo"], self["category"])

    @property
    def merged(self) -> bool:
        return bool(self["merged_at"] and self["merge_commit"])

    @property
    def decided(self) -> bool:
        return bool(self["closed_at"] or self["merged_at"])


def load(path: Path) -> list[dict]:
    pulls = [json.loads(line) for line in path.read_text().splitlines() if line.strip()]
    errors = []
    for p in pulls:
        for k in ("id", "repo", "category", "author", "opened_at"):
            if not p.get(k):
                errors.append(f"{p.get('id', '?')}: missing {k}")
        if p.get("author") not in ("agent", "human"):
            errors.append(f"{p.get('id')}: author must be agent or human")
        d = p.get("disposition")
        if p.get("author") == "agent" and (p.get("closed_at") or p.get("merged_at")):
            if not d or d.get("code") not in REASON_CODES:
                errors.append(f"{p.get('id')}: a decided agent pull request needs a disposition code (REL-033)")
            elif d["code"] == "other" and not d.get("note"):
                errors.append(f"{p.get('id')}: disposition 'other' needs a note")
    if errors:
        raise ValueError("invalid pull-request records:\n" + "\n".join(errors))
    return pulls


def measure(raw: list[dict], repos: dict[str, Path], ref: str, as_of: datetime) -> list[Pull]:
    pulls = [Pull(r) for r in raw]
    reverted = {name: reverts(path, ref) for name, path in repos.items()}
    for p in pulls:
        if not p.merged:
            continue
        repo = repos.get(p["repo"])
        if repo is None:
            raise ValueError(f"{p['id']}: no local clone for {p['repo']} (use --repo NAME=PATH)")
        commit = git(repo, "rev-parse", f"{p['merge_commit']}^{{commit}}").strip()
        merged = when(p["merged_at"])
        if p["author"] == "agent":
            record = authorship(repo, commit)
            if record is None:
                continue  # unattributed: reported, and fails the gate (REL-064)
            p.authored = lines_by_kind(record, "agent")
            p.agent_lines = sum(len(v) for v in p.authored.values())
            proposed = p["proposed_lines"] or 0
            p.rewrite = max(0, proposed - p.agent_lines) / proposed if proposed else None
        else:
            p.authored = added_lines(repo, commit)
        for days in HORIZONS:
            due = merged + timedelta(days=days)
            if due > as_of:
                p.retained[days] = None  # not yet measurable
                continue
            head = horizon_commit(repo, ref, due)
            total = sum(len(v) for v in p.authored.values())
            p.retained[days] = (present(repo, head, commit, p.authored) if head else 0, total)
        if merged + timedelta(days=REVERT_WINDOW) <= as_of:
            at = reverted[p["repo"]].get(commit)
            p.reverted = at is not None and at <= merged + timedelta(days=REVERT_WINDOW)
    return pulls


def _rate(num: int, den: int) -> float | None:
    return num / den if den else None


def _median(values: list[float]) -> float | None:
    return statistics.median(values) if values else None


def _queue(pulls: list[Pull], as_of: datetime) -> dict[str, Any]:
    """Open agent pull requests per day: the review queue (REL-042)."""
    agent = [p for p in pulls if p["author"] == "agent"]
    if not agent:
        return {"max": 0, "mean": None}
    start = min(when(p["opened_at"]) for p in agent).date()
    days, counts = start, []
    while days <= as_of.date():
        noon = datetime.combine(days, datetime.min.time(), timezone.utc) + timedelta(hours=12)
        counts.append(sum(1 for p in agent if when(p["opened_at"]) <= noon
                          and not (when(p["closed_at"] or p["merged_at"]) or as_of) <= noon))
        days += timedelta(days=1)
    return {"max": max(counts), "mean": round(sum(counts) / len(counts), 2)}


def group(pulls: list[Pull], author: str) -> dict[str, Any]:
    ps = [p for p in pulls if p["author"] == author]
    decided = [p for p in ps if p.decided]
    merged = [p for p in ps if p.merged]
    out: dict[str, Any] = {"pull_requests": len(ps), "decided": len(decided), "merged": len(merged)}
    if author == "agent":
        attributed = [p for p in merged if p.agent_lines is not None]
        accepted = [p for p in attributed if p.rewrite is not None and p.rewrite <= REWRITE_LIMIT]
        out["unattributed_merged"] = sorted(p["id"] for p in merged if p.agent_lines is None)
        out["accepted"] = len(accepted)
        out["accepted_change"] = _rate(len(accepted), len(decided))
        cost = sum(p["cost_usd"] or 0 for p in ps)
        out["cost_usd"] = round(cost, 2)
        out["cost_per_accepted"] = round(cost / len(accepted), 2) if accepted else None
    else:
        out["merge_rate"] = _rate(len(merged), len(decided))
    for days in HORIZONS:
        measured = [p.retained[days] for p in merged if p.retained.get(days)]
        kept, total = sum(m[0] for m in measured), sum(m[1] for m in measured)
        out[f"retention_{days}"] = _rate(kept, total)
        out[f"retention_{days}_changes"] = len(measured)
        out[f"retention_{days}_pending"] = sum(1 for p in merged if p.retained.get(days, 0) is None)
    window = [p for p in merged if p.reverted is not None]
    out["revert_rate_30"] = _rate(sum(p.reverted for p in window), len(window))
    out["revert_window_changes"] = len(window)
    for k in ("review_minutes", "comments", "rounds"):
        out[f"median_{k}"] = _median([p[k] for p in decided if p[k] is not None])
    ci = [p for p in ps if p["first_pass_ci"] is not None]
    out["first_pass_ci"] = _rate(sum(bool(p["first_pass_ci"]) for p in ci), len(ci))
    out["defects"] = sum(len(p["defects"] or []) for p in merged)
    out["security_findings"] = sum(1 for p in merged for d in (p["defects"] or []) if d.get("security"))
    return out


def weekly_activity(pulls: list[Pull], author: str) -> list[tuple[str, float]]:
    """Mean reviewer comments plus rounds per decided pull request, by ISO week decided (REL-063)."""
    weeks: dict[str, list[float]] = defaultdict(list)
    for p in pulls:
        if p["author"] == author and p.decided:
            at = when(p["merged_at"] or p["closed_at"])
            y, w, _ = at.isocalendar()
            weeks[f"{y}-W{w:02d}"].append((p["comments"] or 0) + (p["rounds"] or 0))
    return [(w, round(sum(v) / len(v), 2)) for w, v in sorted(weeks.items())]


def alarm(agent: list[tuple[str, float]], human: list[tuple[str, float]], rule: dict) -> dict[str, Any]:
    """Rising review activity on agent changes is a quality alarm (REL-063)."""
    rising = int(rule.get("rising_weeks", 3))
    margin = float(rule.get("margin", 0.25))
    baseline = statistics.mean(v for _, v in human) if human else None
    reasons = []
    values = [v for _, v in agent]
    if len(values) > rising and all(values[-i] > values[-i - 1] for i in range(1, rising + 1)):
        reasons.append(f"agent review activity rose for {rising} consecutive weeks")
    if values and baseline is not None and values[-1] > baseline * (1 + margin):
        reasons.append(f"latest agent week {values[-1]} is above the human baseline {baseline:.2f} by more than {margin:.0%}")
    return {"active": bool(reasons), "reasons": reasons, "human_baseline": baseline}


def analyse(raw: list[dict], repos: dict[str, Path], ref: str, as_of: datetime,
            plan: dict | None = None) -> dict[str, Any]:
    pulls = measure(raw, repos, ref, as_of)
    strata: dict[tuple[str, str], list[Pull]] = defaultdict(list)
    for p in pulls:
        strata[p.stratum].append(p)
    controlled = {k for k, ps in strata.items() if any(p["author"] == "human" for p in ps)}
    compared = [p for p in pulls if p.stratum in controlled]
    codes: dict[str, int] = defaultdict(int)
    for p in pulls:
        if p["author"] == "agent" and p["disposition"]:
            codes[p["disposition"]["code"]] += 1
    agent_weeks, human_weeks = weekly_activity(compared, "agent"), weekly_activity(compared, "human")
    incidents = [i | {"pull": p["id"]} for p in pulls if p["author"] == "agent" for i in (p["incidents"] or [])]
    return {
        "as_of": as_of.isoformat(),
        "strata": [{"repo": r, "category": c, "agent": sum(p["author"] == "agent" for p in strata[(r, c)]),
                    "human": sum(p["author"] == "human" for p in strata[(r, c)]),
                    "control": (r, c) in controlled} for r, c in sorted(strata)],
        "agent": group(compared, "agent"),
        "human": group(compared, "human"),
        "uncontrolled_agent_pull_requests": sorted(p["id"] for p in pulls if p["author"] == "agent" and p.stratum not in controlled),
        "queue": _queue(compared, as_of),
        "dispositions": dict(sorted(codes.items())),
        "review_activity": {"agent": agent_weeks, "human": human_weeks,
                            "alarm": alarm(agent_weeks, human_weeks, (plan or {}).get("alarm", {}))},
        "incidents": incidents,
        "first_opened_at": min((p["opened_at"] for p in pulls), default=None),
        "external_references": [r | {"gate": False} for r in (plan or {}).get("external_references", [])],
    }


# ---- the gate ------------------------------------------------------------------------------------


def _n(v: Any) -> str:
    return "not measured" if v is None else (f"{v:.3f}" if isinstance(v, float) else str(v))


def gate(report: dict, plan: dict, policy: dict) -> dict[str, Any]:
    """Release stage 4 to 5 (REL-010), against the pre-registered plan (REL-065)."""
    t = plan["targets"]
    a, h = report["agent"], report["human"]
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, ok: bool | None, detail: str) -> None:
        checks.append((name, bool(ok), detail))

    registered, first = when(plan.get("registered_at")), when(report.get("first_opened_at"))
    check("plan registered before the stage (REL-065)", registered and first and registered < first,
          f"registered {plan.get('registered_at')}, first pull request {report.get('first_opened_at')}")
    check("control group (REL-045)", plan.get("control") and h["decided"] >= t["min_human_prs"],
          f"{h['decided']} decided human pull requests in the same strata; minimum {t['min_human_prs']}")
    check("agent sample", a["decided"] >= t["min_agent_prs"],
          f"{a['decided']} decided agent pull requests; minimum {t['min_agent_prs']}")
    check("authorship records (REL-064)", not a["unattributed_merged"],
          "every merged agent change has an authorship record" if not a["unattributed_merged"]
          else f"no record: {', '.join(a['unattributed_merged'])}")
    check("accepted change (REL-040)", a["accepted_change"] is not None and a["accepted_change"] >= t["accepted_change_min"],
          f"{_n(a['accepted_change'])} against a minimum of {t['accepted_change_min']}")
    for days in HORIZONS:
        ar, hr, m = a[f"retention_{days}"], h[f"retention_{days}"], t[f"retention_{days}_margin"]
        check(f"retention at {days} days (REL-041)", ar is not None and hr is not None and ar >= hr - m,
              f"agent {_n(ar)}, human {_n(hr)}, allowed margin {m}")
    ar, hr = a["revert_rate_30"], h["revert_rate_30"]
    check("revert rate within 30 days (REL-041)", ar is not None and hr is not None and ar <= hr + t["revert_margin"],
          f"agent {_n(ar)}, human {_n(hr)}, allowed margin {t['revert_margin']}")
    for k in ("review_minutes", "comments", "rounds"):
        av, hv, ratio = a[f"median_{k}"], h[f"median_{k}"], t[f"{k}_ratio_max"]
        check(f"median {k.replace('_', ' ')} per pull request (REL-042)",
              av is not None and hv is not None and av <= max(hv, 1) * ratio,
              f"agent {_n(av)}, human {_n(hv)}, at most {ratio} times the human value")
    check("first-pass CI rate (REL-042)", a["first_pass_ci"] is not None and a["first_pass_ci"] >= t["first_pass_ci_min"],
          f"{_n(a['first_pass_ci'])} against a minimum of {t['first_pass_ci_min']}")
    check("cost per accepted change (REL-042)",
          a["cost_per_accepted"] is not None and a["cost_per_accepted"] <= t["cost_per_accepted_max_usd"],
          f"{_n(a['cost_per_accepted'])} USD against a budget of {t['cost_per_accepted_max_usd']}")
    sev1 = [i for i in report["incidents"] if i.get("severity") == 1 and i.get("attributable")]
    check("no severity-1 incident attributable to the system", not sev1,
          "none" if not sev1 else ", ".join(f"{i['id']} ({i['pull']})" for i in sev1))
    check("review activity alarm (REL-063)", not report["review_activity"]["alarm"]["active"],
          "; ".join(report["review_activity"]["alarm"]["reasons"]) or "not raised")
    approval = plan.get("approvals", {}).get("engineering_security") or {}
    check("engineering-security approval (REL-050)",
          approval.get("by") and approval.get("at") and isinstance(approval.get("residual_risks"), list),
          f"by {approval.get('by')} on {approval.get('at')}, {len(approval.get('residual_risks') or [])} residual risks accepted"
          if approval else "not recorded")
    repos = sorted({s["repo"] for s in report["strata"] if s["agent"]})
    opted = {k.lower(): v for k, v in policy.get("repositories", {}).items()}
    missing = [r for r in repos if not (opted.get(r.lower(), {}).get("opt_in") or {}).get("owners")]
    check("repository owners' opt-in (REL-052)", not missing,
          f"{len(repos)} write-enabled repositories opted in" if not missing else f"no opt-in: {', '.join(missing)}")
    return {"stage": plan.get("stage", "4->5"), "pass": all(ok for _, ok, _ in checks),
            "checks": [{"check": n, "pass": ok, "detail": d} for n, ok, d in checks]}


def _fmt(v: Any) -> str:
    if v is None:
        return "not measured"
    if isinstance(v, float):
        return f"{v:.3f}"
    return str(v)


def markdown(report: dict, decision: dict | None) -> str:
    a, h = report["agent"], report["human"]
    md = [f"# Write-pilot outcomes (as of {report['as_of']})", "",
          "Agent pull requests against human pull requests in the same repositories and task categories (REL-045).", "",
          "| Measure | Agent | Human |", "|---|---|---|"]
    rows = [("Pull requests (decided)", f"{a['pull_requests']} ({a['decided']})", f"{h['pull_requests']} ({h['decided']})"),
            ("Accepted change (REL-040)", _fmt(a["accepted_change"]), f"merge rate {_fmt(h['merge_rate'])}")]
    for days in HORIZONS:
        rows.append((f"Retention at {days} days (REL-041)",
                     f"{_fmt(a[f'retention_{days}'])} over {a[f'retention_{days}_changes']} changes, {a[f'retention_{days}_pending']} pending",
                     f"{_fmt(h[f'retention_{days}'])} over {h[f'retention_{days}_changes']} changes, {h[f'retention_{days}_pending']} pending"))
    rows += [("Revert rate within 30 days", _fmt(a["revert_rate_30"]), _fmt(h["revert_rate_30"])),
             ("Median review minutes", _fmt(a["median_review_minutes"]), _fmt(h["median_review_minutes"])),
             ("Median comments", _fmt(a["median_comments"]), _fmt(h["median_comments"])),
             ("Median review rounds", _fmt(a["median_rounds"]), _fmt(h["median_rounds"])),
             ("First-pass CI rate", _fmt(a["first_pass_ci"]), _fmt(h["first_pass_ci"])),
             ("Linked defects (security)", f"{a['defects']} ({a['security_findings']})", f"{h['defects']} ({h['security_findings']})"),
             ("Cost per accepted change, USD", _fmt(a["cost_per_accepted"]), "—")]
    md += [f"| {n} | {x} | {y} |" for n, x, y in rows]
    md += ["", f"Review queue: at most {report['queue']['max']} open agent pull requests, {report['queue']['mean']} on average.", ""]
    if report["uncontrolled_agent_pull_requests"]:
        md += [f"Left out for lack of a human control: {', '.join(report['uncontrolled_agent_pull_requests'])}.", ""]
    if a["unattributed_merged"]:
        md += [f"Merged without an authorship record (REL-064): {', '.join(a['unattributed_merged'])}.", ""]
    md += ["## Dispositions (REL-033)", "", "| Code | Pull requests |", "|---|---|"]
    md += [f"| {c} | {n} |" for c, n in report["dispositions"].items()] or ["| none | 0 |"]
    al = report["review_activity"]["alarm"]
    md += ["", "## Review activity (REL-063)", "", f"Alarm: {'raised: ' + '; '.join(al['reasons']) if al['active'] else 'not raised'}.", ""]
    if report["external_references"]:
        md += ["## External reference points (REL-062, not a gate)", "", "| Source | Merge rate |", "|---|---|"]
        md += [f"| {r.get('name')} ({r.get('source')}) | {_fmt(r.get('merge_rate'))} |" for r in report["external_references"]]
        md += [f"| This pilot, agent | {_fmt(_rate(a['merged'], a['decided']))} |", ""]
    if decision:
        md += [f"## Gate {decision['stage']}: {'pass' if decision['pass'] else 'not passed'}", "", "| Check | Result | Detail |", "|---|---|---|"]
        md += [f"| {c['check']} | {'pass' if c['pass'] else 'FAIL'} | {c['detail']} |" for c in decision["checks"]]
    return "\n".join(md) + "\n"
