"""Governed recorder datasets and an offline pairwise reranker (BP-48)."""

from __future__ import annotations

import argparse
import hashlib
import hmac
import json
import math
import os
import re
import time
from collections import Counter
from pathlib import Path

from . import layers
from .recorder import Bundle, canonical, read_jsonl
from .utilisation import CITATION, EDIT_TOOLS, READ_TOOLS, _timeline, span

RETENTION_MS = 30 * 24 * 60 * 60 * 1000
ROUTES = {"concept", "change", "issue"}
OUTCOMES = {"accepted", "rejected", "merged", "reverted", "failed"}
BLOCKED = {"ignored", "sensitive", "unscanned", "has-secrets", "suspected-injection", "unicode-hazard"}
WORDS = re.compile(r"[a-z0-9]+")
LOWER_ASCII = str.maketrans("ABCDEFGHIJKLMNOPQRSTUVWXYZ", "abcdefghijklmnopqrstuvwxyz")
FROZEN_MS = 1796083200000


def _digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def _id(key, *parts):
    return hmac.digest(key, canonical(parts).encode(), "sha256").hex()


def words(text):
    return set(WORDS.findall(text.translate(LOWER_ASCII)))


def features(query, path):
    """Path metadata only. Keep this feature order in sync with the Rust adapter."""
    encoded = query.encode()
    if len(encoded) > 2000:
        query = encoded[:2000].decode(errors="ignore")
        query = query.rsplit("\n", 1)[0]
    q = words(query)
    matched = len(q & words(path))
    leaf = words(path.rsplit("/", 1)[-1])
    return [matched / max(1, len(q)), len(q & leaf) / max(1, len(leaf)),
            min(8, path.count("/")) / 8, float(path.endswith(".rs"))]


def _path(path):
    return bool(path) and all(part not in {"", ".", "..", ".git"} for part in path.lower().split("/")) \
        and not any(ord(c) < 32 or c in "\\:" for c in path)


def _full_files(response):
    if response.get("omitted") or response.get("next_cursor"):
        return set()
    paths = set()
    for item in response.get("results", []):
        data = item.get("data") or {}
        if data.get("kind") == "snippet" and data.get("start_line") == 1 and data.get("total_lines") \
                and data.get("end_line") == data["total_lines"] and not data.get("elided"):
            paths.add(span(item.get("citation", "")).path)
    return paths


def observations(bundle, repo, result=None):
    """Convert one recorder timeline to ephemeral labelled search observations."""
    result = bundle.result() if result is None else result
    citations = [span(m.group(0)) for m in CITATION.finditer(result.get("answer") or "")]
    timeline = _timeline(bundle)
    if any((x.get("response", {}).get("scope") or {}).get("repo") not in (None, repo)
           for _, source, x in timeline if source == "cerag" and isinstance(x.get("response"), dict)):
        # Answers and harness actions cannot be attributed safely in a multi-repository session.
        return
    for i, (_, source, exchange) in enumerate(timeline):
        if source != "cerag" or exchange.get("tool") != "search" or exchange.get("is_error"):
            continue
        response = exchange.get("response") or {}
        route = (response.get("route") or {}).get("class")
        query = (exchange.get("args") or {}).get("query")
        if (response.get("scope") or {}).get("repo") != repo or route not in ROUTES or not isinstance(query, str) or not query:
            continue
        opened, edited = set(), set()
        for _, kind, event in timeline[i + 1:]:
            args = event.get("args") or {}
            path = args.get("path") or args.get("file_path")
            if kind == "cerag" and event.get("tool") == "open" and not event.get("is_error"):
                later = event.get("response") or {}
                if (later.get("scope") or {}).get("repo") == repo:
                    opened.update(_full_files(later))
            if kind == "harness" and event.get("status") == "ok" and isinstance(path, str) and path:
                if event.get("tool") in EDIT_TOOLS:
                    edited.add(path)
                if event.get("tool") in READ_TOOLS and set(args) <= {"path", "file_path"}:
                    opened.add(path)
        items = []
        for item in response.get("results", []):
            target = span(item.get("citation", ""))
            if item.get("trust") not in {"S", "R1"} or BLOCKED.intersection(item.get("class") or []) \
                    or not _path(target.path):
                continue
            items.append((target, any(target.overlaps(c) for c in citations), target.path in opened,
                          target.path in edited))
        yield query, route, items


def authorized_bundles(bundles, policy, *, tenant, actor, key, now_ms):
    """Apply consent and access checks before opening any cassette or transcript."""
    if tenant != policy["tenant"] or len(key) < 32:
        raise ValueError("invalid dataset scope")
    authorized = set(policy["readers"].get(actor, []))
    consent = set(policy["opt_in"])
    if not authorized:
        raise PermissionError("trace access denied")
    seen = set()
    for bundle in sorted(bundles, key=lambda b: b.dir):
        manifest = bundle.manifest()
        meta = manifest.get("training") or {}
        created = manifest.get("created_ms")
        if meta.get("tenant") != tenant or type(created) is not int or not 0 <= now_ms - created < RETENTION_MS:
            continue
        repo, user, session = (meta.get(name) for name in ("repo", "user", "session"))
        if not all(isinstance(v, str) and v for v in (repo, user, session)) or (repo, session) in seen:
            continue
        if repo not in authorized or repo not in consent or repo not in policy["subjects"].get(user, []):
            continue
        seen.add((repo, session))
        yield bundle, manifest, repo, user, session, created


def dataset(bundles, policy, *, tenant, actor, key, now_ms, cap=256):
    """Read only owner-consented, authorized and current sessions in a trusted bundle root."""
    if cap < 1:
        raise ValueError("invalid example cap")
    staged = []
    for bundle, _, repo, user, session, created in authorized_bundles(
            bundles, policy, tenant=tenant, actor=actor, key=key, now_ms=now_ms):
        user_id = _id(key, tenant, "user", user)
        result = bundle.result()
        outcome = result.get("outcome")
        outcome = outcome if outcome in OUTCOMES else "unknown"
        for i, (query, route, items) in enumerate(observations(bundle, repo, result)):
            candidates = [{"item": _id(key, tenant, repo, target.path, target.start, target.end),
                           "features": features(query, target.path), "cited": cited, "opened": opened,
                           "edited": edited, "label": "positive" if cited or opened or edited else "weak_negative"}
                          for target, cited, opened, edited in items[:100]]
            staged.append({"id": _id(key, tenant, repo, session, i), "user": user_id,
                           "query": _id(key, tenant, "query", query), "route": route, "outcome": outcome,
                           "split": "held_out" if int(_digest("bp48:" + user_id), 16) % 5 == 0 else "train",
                           "expires_ms": created + RETENTION_MS, "results": candidates, "repo": repo})
    counts = Counter()
    rows = []
    for row in sorted(staged, key=lambda r: r["id"]):
        n = len(row["results"])
        if row["split"] == "train":
            if counts[row["user"]] + n > cap:
                continue
            counts[row["user"]] += n
        rows.append(row)
    return {"schema": 1, "tenant": tenant, "rows": rows}


def train(data, tenant, now_ms):
    """Deterministic pairwise logistic descent, with 0.25 weight for weak negatives."""
    if data["schema"] != 1 or data["tenant"] != tenant:
        raise ValueError("dataset belongs to another tenant")
    pairs, repos = [], set()
    for row in data["rows"]:
        if row["split"] != "train" or not 0 < row["expires_ms"] - now_ms <= RETENTION_MS:
            continue
        positives = [x["features"] for x in row["results"] if x["label"] == "positive"]
        negatives = [x["features"] for x in row["results"] if x["label"] == "weak_negative"]
        if positives and negatives:
            repos.add(row["repo"])
        pairs.extend([a - b for a, b in zip(p, n)] for p in positives for n in negatives)
    if not pairs:
        raise ValueError("no retained training pairs")
    weights = [0.0] * 4
    for _ in range(120):
        gradient = [0.01 * w for w in weights]
        for pair in pairs:
            margin = sum(x * w for x, w in zip(pair, weights))
            scale = 0.25 / (len(pairs) * (1 + math.exp(margin)))
            for i, x in enumerate(pair):
                gradient[i] -= scale * x
        weights = [w - g for w, g in zip(weights, gradient)]
    model = {"schema": 1, "provider": "local", "id": "cerag-trace-linear",
             "tenant": tenant, "repos": sorted(repos), "weights": weights}
    return {**model, "version": _digest(canonical(model))[:24]}, len(pairs)


def benchmark(source):
    """Build reproducible candidate pools from local BP-31 queries and gold files."""
    groups = {"train": [], "test": []}
    for row in read_jsonl(source):
        package = row["path"].split("/", 1)[0]
        group = "test" if int(_digest(package), 16) % 3 == 0 else "train"
        groups[group].append(row)
    test_queries = {row["text"].strip().lower() for row in groups["test"]}
    for name, records in groups.items():
        files = {}
        for row in records:
            files.setdefault(row["path"], set()).update(words(row["symbol"]))
        for row in records:
            if name == "train" and row["text"].strip().lower() in test_queries:
                continue
            q = words(row["text"])
            order = sorted(files, key=lambda p: (-len(q & (files[p] | words(p))), p))
            # A copied benchmark query is used only as synthetic input. Gold is never injected.
            yield name, row, order[:20]


def synthetic(source, root, repo):
    """Write ordinary recorder bundles with deterministic timestamps and agent actions."""
    if root.exists():
        raise FileExistsError("synthetic output must be a fresh directory")
    for split, row, candidates in benchmark(source):
        if split != "train":
            continue
        for tenant in ("local", "other"):
            query_id = row["_id"]
            number = int(query_id[1:])
            user = f"user-{number % 16}"
            b = Bundle(root / tenant / query_id)
            b.write_manifest(created_ms=FROZEN_MS, training={"tenant": tenant, "repo": repo,
                                                            "user": user, "session": query_id})
            def exchange(seq, tool, args, results):
                key = f"synthetic-{seq}"
                b._write(f"cassette/tools/{key}.json", {"tool": tool, "args": args, "response": {
                    "route": {"class": "concept"}, "scope": {"repo": repo}, "results": results}})
                b._append("cassette/index.jsonl", {"kind": "tool", "hash": key, "ts_ms": FROZEN_MS, "seq": seq})
            gold = row["path"]
            exchange(0, "search", {"query": row["text"]}, [
                {"citation": p, "trust": "R1", "class": []} for p in candidates])
            used = gold in candidates
            if used and number % 3 == 1:
                exchange(1, "open", {"target": gold}, [{"citation": gold, "data": {
                    "kind": "snippet", "start_line": 1, "end_line": 2, "total_lines": 2}}])
            if used and number % 3 == 2:
                b._append("events.jsonl", {"event": "harness_tool_called", "tool": "edit_file", "status": "ok",
                                          "args": {"path": gold}, "ts_ms": FROZEN_MS, "seq": 1})
            b._write("result.json", {"outcome": "accepted" if used else "failed",
                                     "answer": gold if used and number % 3 == 0 else ""})


def evaluate(source, model, latency_budget=500):
    runs = {"base": [], "trace": []}
    for split, row, order in benchmark(source):
        if split != "test":
            continue
        common = {"query": row["_id"], "class": "concept", "usd": 0.0}
        gold = row["path"]
        def rr10(paths):
            return next((1 / (i + 1) for i, p in enumerate(paths[:10]) if p == gold), 0.0)
        runs["base"].append({**common, "rr10": rr10(order), "latency_ms": 0.0})
        start = time.perf_counter()
        ranked = sorted(order, key=lambda p: -sum(w * x for w, x in zip(model["weights"], features(row["text"], p))))
        runs["trace"].append({**common, "rr10": rr10(ranked), "latency_ms": (time.perf_counter() - start) * 1000})
    return layers.decide(runs, "trace", "base", "trace-trained metadata reranker",
                         latency_budget={"trace": latency_budget}), runs


def bundles(root):
    """Scan a trusted recorder root in deterministic order."""
    return (Bundle(p.parent) for p in sorted(root.glob("**/manifest.json")))


def write_private(path, text):
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w") as out:
        out.write(text)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("synthetic", "dataset", "train", "eval", "simulate", "cluster"))
    parser.add_argument("source", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--tenant", default="local")
    parser.add_argument("--repo", default="fixture/crates")
    parser.add_argument("--policy", type=Path)
    parser.add_argument("--actor", default="reviewer")
    parser.add_argument("--key-file", type=Path)
    parser.add_argument("--cap", type=int, default=256)
    parser.add_argument("--model", type=Path)
    parser.add_argument("--now-ms", type=int)
    parser.add_argument("--known", type=Path, help="one previously reviewed cluster id per line")
    parser.add_argument("--review", type=Path, help="reviewed cluster annotations in JSON")
    parser.add_argument("--tasks-out", type=Path, help="write reviewed regression candidates as task JSONL")
    args = parser.parse_args(argv)
    now = args.now_ms if args.now_ms is not None else int(time.time() * 1000)
    if args.operation == "synthetic":
        synthetic(args.source, args.out, args.repo)
    elif args.operation in ("dataset", "cluster"):
        if args.policy is None or args.key_file is None:
            parser.error("trace access requires an owner policy and tenant key file")
        policy = json.loads(args.policy.read_text())
        scope = dict(tenant=args.tenant, actor=args.actor, key=args.key_file.read_bytes(), now_ms=now)
        if args.operation == "dataset":
            data = dataset(bundles(args.source), policy, **scope, cap=args.cap)
        else:
            from .rank_experiments import clusters
            known = set(args.known.read_text().splitlines()) if args.known else set()
            reviews = json.loads(args.review.read_text()) if args.review else {}
            data = clusters(bundles(args.source), policy, **scope, known=known, reviews=reviews)
            if args.tasks_out:
                write_private(args.tasks_out, "".join(canonical(t) + "\n" for t in data["regression_tasks"]))
        write_private(args.out, canonical(data) + "\n")
    elif args.operation == "simulate":
        from .rank_experiments import simulate
        data = json.loads(args.source.read_text())
        if data["tenant"] != args.tenant:
            raise ValueError("dataset belongs to another tenant")
        write_private(args.out, canonical(simulate(data, now)) + "\n")
    elif args.operation == "train":
        model, pairs = train(json.loads(args.source.read_text()), args.tenant, now)
        write_private(args.out, canonical(model) + "\n")
        print(f"{pairs} training pairs, version {model['version']}")
    else:
        if args.model is None:
            parser.error("eval requires --model")
        model = json.loads(args.model.read_text())
        decision, runs = evaluate(args.source, model)
        args.out.mkdir()
        for arm, rows in runs.items():
            (args.out / f"{arm}.perquery.jsonl").write_text("".join(canonical(r) + "\n" for r in rows))
        (args.out / "gate.md").write_text(layers.decision_md(decision, {"Queries": decision.overall.n,
                                                                        "Private D12": "unavailable"}))


if __name__ == "__main__":
    main()
