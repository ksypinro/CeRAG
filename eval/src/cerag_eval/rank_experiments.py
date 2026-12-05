"""Team-draft experiments and structured transcript failure review (BP-48)."""

from __future__ import annotations

import math
import random
from collections import Counter, defaultdict, deque
from dataclasses import dataclass, field

from .miner import trace_regression_task
from .rank import _digest, _id, authorized_bundles, observations
from .stats import wilson

TOOLS = {"search", "open", "symbol", "references", "context_pack", "validate", "read_file", "edit_file"}


def draft(left, right, *, first, limit=10):
    """A deduplicated team draft. Credit goes to the team that supplied each item."""
    if first not in (0, 1):
        raise ValueError("invalid first team")
    if list(left) == list(right):
        # Identical slates supply no comparative evidence.
        return [(item, None) for item in list(dict.fromkeys(left))[:limit]]
    queues = [deque(left), deque(right)]
    taken, seen = [], set()
    team = first
    while len(taken) < limit and any(queues):
        q = queues[team]
        while q and q[0] in seen:
            q.popleft()
        if q:
            item = q.popleft()
            seen.add(item)
            taken.append((item, team))
        team = 1 - team
    return taken


@dataclass
class Trial:
    """Fixed-horizon comparison with earlier stops only for guardrail breaches."""

    horizon: int = 400
    latency_budget_ms: float = 500
    empty_budget: float = 0.05
    min_votes: int = 50
    guardrail_min: int = 20
    latencies: list[float] = field(default_factory=list)
    votes: list[int] = field(default_factory=lambda: [0, 0])
    empty: int = 0
    invalid: int = 0
    neutral: int = 0
    stopped: str | None = None

    def observe(self, ranking, cited, latency_ms):
        if self.stopped:
            raise ValueError("experiment already stopped")
        if not math.isfinite(latency_ms) or latency_ms < 0:
            raise ValueError("invalid latency")
        choices = dict(ranking)
        self.latencies.append(latency_ms)
        self.empty += not ranking
        if cited is not None:
            if cited not in choices:
                self.invalid += 1
            elif choices[cited] is None:
                self.neutral += 1
            else:
                self.votes[choices[cited]] += 1
        n = len(self.latencies)
        if self.invalid:
            self.stopped = "invalid_citation"
        elif n >= self.guardrail_min and self.empty / n > self.empty_budget:
            self.stopped = "empty_results"
        elif n >= self.guardrail_min and self.p95 > self.latency_budget_ms:
            self.stopped = "latency"
        elif n == self.horizon:
            self.stopped = "horizon"

    @property
    def p95(self):
        values = sorted(self.latencies)
        return values[math.ceil(0.95 * len(values)) - 1] if values else 0.0

    def report(self):
        n = sum(self.votes)
        interval = wilson(self.votes[1], n) if n else None
        winner = None
        if self.stopped == "horizon" and n >= self.min_votes:
            if interval.low > 0.5:
                winner = 1
            if interval.high < 0.5:
                winner = 0
        return {"stop": self.stopped, "winner": winner, "impressions": len(self.latencies),
                "votes": self.votes.copy(), "neutral_citations": self.neutral, "p95_ms": self.p95,
                "empty": self.empty, "invalid": self.invalid,
                "team_1_95_interval": [interval.low, interval.high] if interval else None}


def simulate(data, now_ms):
    """Known-good and equal arms under a seeded position-biased synthetic citation model."""
    rows = [r for r in data["rows"] if r["split"] == "held_out" and r["expires_ms"] > now_ms
            and any(x["label"] == "positive" for x in r["results"])
            and sum(x["label"] == "weak_negative" for x in r["results"]) >= 5]
    if not rows:
        raise ValueError("no eligible held-out traces")
    out = {}
    for name in ("known_better", "equal"):
        rng = random.Random(48)
        trial = Trial()
        while not trial.stopped:
            row = rng.choice(rows)
            pos = [x["item"] for x in row["results"] if x["label"] == "positive"]
            neg = [x["item"] for x in row["results"] if x["label"] == "weak_negative"]
            left = neg[:5] + pos + neg[5:]
            right = pos + neg if name == "known_better" else left
            ranking = draft(left, right, first=rng.randrange(2))
            choice = next((doc for i, (doc, _) in enumerate(ranking)
                           if doc in pos and rng.random() < 0.9 / (1 + i)), None)
            trial.observe(ranking, choice, 10)
        out[name] = trial.report()
    return {"eligible_held_out_traces": len(rows), "simulation": out}


def _flags(bundle, repo, result):
    """Summarize failure evidence without copying transcript text."""
    flags = set()
    outcome = result.get("outcome")
    if outcome in ("failed", "rejected", "reverted") or result.get("score") == 0:
        flags.add("unsuccessful_outcome")
    searches = list(observations(bundle, repo, result))
    if any(not items for _, _, items in searches):
        flags.add("no_eligible_results")
    if searches and not any(c or o or e for _, _, items in searches for _, c, o, e in items):
        flags.add("no_result_used")
    for event in bundle.events():
        if event.get("event") == "harness_tool_called" and event.get("status") == "error":
            tool = event.get("tool")
            flags.add("tool_error_" + (tool if tool in TOOLS else "other"))
        if event.get("event") == "run_aborted":
            flags.add("run_aborted")
    return flags


def clusters(bundles, policy, *, tenant, actor, key, now_ms, known=(), reviews=None):
    """Group failed recorder transcripts by exact structured failure signatures."""
    groups = defaultdict(list)
    for bundle, _, repo, _, session, _ in authorized_bundles(
            bundles, policy, tenant=tenant, actor=actor, key=key, now_ms=now_ms):
        flags = _flags(bundle, repo, bundle.result())
        if flags:
            groups[tuple(sorted(flags))].append({"repo": repo, "audit_id": _id(key, tenant, repo, session)})
    report, pending, tasks = [], [], []
    for flags, members in sorted(groups.items()):
        cluster = "trace-" + _digest("|".join(flags))[:16]
        # Keep one representative per repository, up to three, independently of bundle enumeration.
        counts = Counter()
        sample = []
        for m in sorted(members, key=lambda m: m["audit_id"]):
            if len(sample) < 3 and not counts[m["repo"]]:
                sample.append(m)
                counts[m["repo"]] += 1
        row = {"id": cluster, "flags": flags, "count": len(members), "sample": sample}
        report.append(row)
        if cluster in known:
            continue
        review = (reviews or {}).get(cluster)
        if review is None:
            pending.append({"cluster": cluster, "required": ["audit_id", "base_commit", "task", "gold_context"]})
            continue
        member = next((m for m in sample if m["audit_id"] == review.get("audit_id")), None)
        if member is None:
            raise ValueError("review must identify an authorized audit sample")
        tasks.append(trace_regression_task(cluster, member["repo"], review, actor))
    return {"tenant": tenant, "clusters": report, "pending_review": pending, "regression_tasks": tasks}
