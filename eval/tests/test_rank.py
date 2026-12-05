import json
import tempfile
import unittest
from pathlib import Path

from cerag_eval.rank import FROZEN_MS, RETENTION_MS, benchmark, bundles, dataset, features, synthetic, train
from cerag_eval.rank_experiments import Trial, clusters, draft, simulate
from cerag_eval.recorder import Bundle
from cerag_eval.tasks import TaskRecord

KEY = bytes(range(32))
NOW = FROZEN_MS
REPO = "fixture.local/eval/crates"
SECRET = "never-retained-secret"
POLICY = {"tenant": "local", "opt_in": [REPO], "readers": {"reviewer": [REPO]},
          "subjects": {f"user-{i}": [REPO] for i in range(16)}}
SCOPE = {"tenant": "local", "actor": "reviewer", "key": KEY, "now_ms": NOW}


def bundle(root, session, *, repo=REPO, tenant="local", user="user-1", created=NOW, outcome="failed"):
    run = Bundle(root / session)
    run.write_manifest(created_ms=created,
                       training={"repo": repo, "tenant": tenant, "user": user, "session": session})
    run._write("result.json", {"outcome": outcome, "answer": f"src/cited.rs:4\n{SECRET}"})

    def tool(seq, name, results, **kwargs):
        run._write(f"cassette/tools/tool-{seq}.json", {
            "tool": name, "args": kwargs, "response": {
                "scope": {"repo": repo}, "route": {"class": "concept"}, "results": results}})
        run._append("cassette/index.jsonl", {"kind": "tool", "hash": f"tool-{seq}", "seq": seq})
    results = [{"trust": "R1", "citation": f"src/{name}.rs:3-5", "class": [], "data": {"text": SECRET}}
               for name in ("cited", "opened", "edited", "ignored", "partial")]
    results.extend([
        {"trust": "R2", "citation": "unreviewed.rs"},
        {"trust": "R1", "citation": SECRET + ".rs", "class": ["has-secrets"]},
    ])
    tool(1, "search", results, query=SECRET)
    tool(2, "open", [
        {"citation": "src/opened.rs:1-8", "data": {"kind": "snippet", "start_line": 1,
                                                   "end_line": 8, "total_lines": 8}},
        {"citation": "src/partial.rs:3-5", "data": {"kind": "snippet", "start_line": 3,
                                                    "end_line": 5, "total_lines": 8}},
    ])
    # Sort after tool calls in the shared timeline.
    run.harness_tool("edit_file", {"path": "src/edited.rs", "content": SECRET}, "", True, 0)
    return run


class GovernedDataset(unittest.TestCase):
    def test_labels_policy_tenant_retention_and_redaction(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            good = bundle(root, "good")
            rest = [bundle(root, "other", tenant="other"), bundle(root, "opted-out", repo="different"),
                    bundle(root, "no-access", user="unknown"), bundle(root, "expired", created=NOW - RETENTION_MS),
                    bundle(root, "future", created=NOW + 1)]
            # The operator and source principal can read the other repo. It still lacks consent.
            policy = {**POLICY, "readers": {"reviewer": [REPO, "different"]},
                      "subjects": {**POLICY["subjects"], "user-1": [REPO, "different"]}}
            data = dataset([good, good, *rest], policy, **SCOPE)
            [row] = data["rows"]
            self.assertEqual(row["route"], "concept")
            self.assertEqual(row["outcome"], "failed")
            self.assertEqual([x["label"] for x in row["results"]],
                             ["positive", "positive", "positive", "weak_negative", "weak_negative"])
            self.assertEqual(sum(x["cited"] for x in row["results"]), 1)
            self.assertEqual(sum(x["opened"] for x in row["results"]), 1)
            self.assertEqual(sum(x["edited"] for x in row["results"]), 1)
            self.assertNotIn(SECRET, json.dumps(data))
            self.assertNotIn("src/opened.rs", json.dumps(data))
            with self.assertRaises(PermissionError):
                dataset([good], policy, **{**SCOPE, "actor": "unknown"})
            with self.assertRaises(ValueError):
                train(data, "other", NOW)
            with self.assertRaisesRegex(ValueError, "no retained"):
                train(data, "local", NOW + RETENTION_MS)

    def test_split_and_cap_are_deterministic(self):
        with tempfile.TemporaryDirectory() as temp:
            runs = [bundle(Path(temp), f"session-{i}-{n}", user=f"user-{i}")
                    for i in range(16) for n in range(2)]
            full = dataset(runs, POLICY, **SCOPE)
            capped = dataset(runs, POLICY, **SCOPE, cap=5)
            self.assertEqual(capped, dataset(reversed(runs), POLICY, **SCOPE, cap=5))
            training = [r["user"] for r in capped["rows"] if r["split"] == "train"]
            held_out = [r["user"] for r in capped["rows"] if r["split"] == "held_out"]
            self.assertTrue(training and held_out)
            self.assertEqual(len(training), len(set(training)))
            self.assertTrue(set(training).isdisjoint(held_out))
            model, count = train(capped, "local", NOW)
            self.assertEqual((model, count), train(capped, "local", NOW))
            self.assertEqual(count, len(training) * 6)
            self.assertLess(len(capped["rows"]), len(full["rows"]))

    def test_synthetic_uses_separate_package_pools_and_emits_same_bundles(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            source = root / "queries.jsonl"
            source.write_text("".join(json.dumps({"_id": f"r{i:04d}", "text": f"locate fixture {i}",
                "path": f"package-{i}/src/fixture-{i}.rs", "symbol": f"fixture_{i}"}) + "\n" for i in range(90)))
            groups = {"train": set(), "test": set()}
            for name, _, paths in benchmark(source):
                groups[name].update(paths)
            self.assertTrue(groups["train"] and groups["test"])
            self.assertTrue(groups["train"].isdisjoint(groups["test"]))
            a, b = root / "a", root / "b"
            synthetic(source, a, REPO)
            synthetic(source, b, REPO)
            self.assertEqual({p.relative_to(a): p.read_bytes() for p in a.rglob("*.json*")},
                             {p.relative_to(b): p.read_bytes() for p in b.rglob("*.json*")})
            data = dataset(bundles(a), POLICY, **SCOPE)
            result = simulate(data, NOW)["simulation"]
            self.assertEqual(result["known_better"]["winner"], 1)
            self.assertIsNone(result["equal"]["winner"])
            self.assertGreater(result["equal"]["neutral_citations"], 0)

    def test_features_match_the_rust_fixture(self):
        self.assertEqual(features("Find CACHE", "src/cache.rs"), [0.5, 0.5, 0.125, 1.0])


class ExperimentAndClustering(unittest.TestCase):
    def test_guardrails_override_vote_and_draft_deduplicates(self):
        ranking = draft(["a", "b", "a"], ["b", "c"], first=0)
        self.assertEqual(ranking, [("a", 0), ("b", 1), ("c", 1)])
        for args, observed, reason in [
            ({}, (ranking, "not-returned", 1), "invalid_citation"),
            ({"guardrail_min": 1}, ([], None, 1), "empty_results"),
            ({"guardrail_min": 1}, (ranking, "b", 501), "latency"),
        ]:
            trial = Trial(**args)
            trial.observe(*observed)
            self.assertEqual(trial.report()["stop"], reason)
            self.assertIsNone(trial.report()["winner"])

    def test_clusters_are_sampled_and_require_human_labels(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            a = bundle(root, "a")
            b = bundle(root, "b", outcome="accepted")
            b.harness_tool("arbitrary-" + SECRET, {}, SECRET, False, 0)
            report = clusters([a, b], POLICY, **SCOPE)
            self.assertEqual(len(report["clusters"]), 2)
            self.assertEqual(len(report["pending_review"]), 2)
            self.assertNotIn(SECRET, json.dumps(report))
            self.assertEqual(report, clusters([b, a], POLICY, **SCOPE))
            first, second = report["clusters"]
            [sample] = first["sample"]
            reviews = {first["id"]: {"audit_id": sample["audit_id"], "base_commit": "a" * 40,
                                     "task": "Where is the audited behavior handled?",
                                     "gold_context": [{"path": "src/reviewed.rs", "start_line": 1, "end_line": 3}]}}
            reviewed = clusters([a, b], POLICY, **SCOPE, reviews=reviews, known={second["id"]})
            self.assertEqual(reviewed["pending_review"], [])
            [task] = reviewed["regression_tasks"]
            self.assertTrue(TaskRecord.from_dict(task).gold_context[0].verified_by_human)
