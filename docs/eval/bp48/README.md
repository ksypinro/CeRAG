# BP-48 evidence

## Offline dataset and ablation

The generator produced 384 recorder bundles, 192 per tenant, from the BP-31
local crate queries. The run below filtered to tenant `local`. It assigned
11 users to training and five to the held-out user set. Training took 126
observations, with 97 positives and 2,423 weak negatives. The 97 positives
comprised 28 citations, 37 full-file opens and 32 edits. The cap kept the
largest training contribution at 240 results. The held-out users supplied
56 observations and 47 positives. The trainer formed 1,843 pairs and
wrote `local/cerag-trace-linear` version `442e6f3fddd29da58467619b`.

**RET-040 decision — REJECT.** The baseline orders candidate paths by overlap
with query terms in their path and symbol metadata. The proxy rescored the
same 20 candidates. Candidate pools have disjoint packages and gold files,
and training excludes any matching normalized evaluation query. The existing
BP-31 gate paired by query, using 2,000 bootstrap draws for each of seeds 0,
1 and 2. The interval below spans all three paired intervals.

| Measure | Baseline | Trace proxy |
|---|---:|---:|
| Concept queries | 107 | 107 |
| Gold ranked first | 56 | 38 |
| Gold in top ten | 90 | 80 |
| Mean reciprocal rank at ten | 0.615 | 0.466 |
| Difference and 95% interval | | −0.149 [−0.227, −0.071] |
| p95 added score time | | 0.198 ms |
| Spend per query | $0 | $0 |

The concept class regressed beyond the 0.02 tolerance. The local timing
measures the Python proxy score and sort on a fixed candidate set.
It leaves end-to-end retrieval latency unmeasured. The private D12 set has yet to
be built. Reviewer sign-off remains open. The production profile keeps its
existing ranker. Training used CPU, with no model weights, GPU or hosted calls.

## Interleaving

The citation simulator sampled the 47 eligible held-out observations with
seed 48. A cited gold item had probability `0.9 / (rank + 1)` with zero-based
ranks. The known better arm placed the gold result first. The baseline placed
five ignored items ahead of it.

| Trial | Impressions | Left / right credit | Neutral citations | Right share 95% interval | Stop |
|---|---:|---:|---:|---|---|
| Known better | 400 | 0 / 265 | 0 | [0.986, 1.000] | Horizon, right wins |
| Identical order | 400 | 0 / 0 | 57 | No comparative votes | Horizon, no winner |

Both trials had zero empty results, zero invalid citations and 10 ms
simulated p95 latency. Separate tests trip all three stop rules.
Live assignment and production measurement remain open.

## Failure review

| Cluster | Failure signals | Count | Audit sample |
|---|---|---:|---|
| `trace-941a18e270216c84` | No result used and unsuccessful outcome | 41 | `045d30a441a2e005f4326a574c7e01309715766c72de039a9b88fefc357447d3` |

The sample points to a synthetic session in `fixture.local/eval/crates`.
This run exported zero approved tasks. A unit test validates a reviewed
candidate through the existing task-record parser. A person is still needed
to review the sample and approve a candidate.

## Reproduce the offline evidence

Use the already-prepared `eval/data/crates/queries.jsonl` described in
[BP-31](../bp31/README.md). The fixture key and clock below are public
constants for the synthetic run.

```sh
export PYTHONPATH=eval/src
bp48_dir=$(mktemp -d /tmp/bp48-evidence.XXXXXX)
python3 - "$bp48_dir" <<'PY'
from pathlib import Path
from cerag_eval.recorder import canonical
import sys
out = Path(sys.argv[1])
repo = "fixture.local/eval/crates"
(out / "policy.json").write_text(canonical({"tenant": "local", "opt_in": [repo],
    "readers": {"reviewer": [repo]}, "subjects": {f"user-{i}": [repo] for i in range(16)}}))
(out / "key").write_bytes(bytes(range(32)))
PY
python3 -m cerag_eval.rank synthetic eval/data/crates/queries.jsonl "$bp48_dir/bundles" --repo fixture.local/eval/crates
python3 -m cerag_eval.rank dataset "$bp48_dir/bundles" "$bp48_dir/data.json" --policy "$bp48_dir/policy.json" --key-file "$bp48_dir/key" --now-ms 1796083200000
python3 -m cerag_eval.rank train "$bp48_dir/data.json" "$bp48_dir/model.json" --now-ms 1796083200000
python3 -m cerag_eval.rank eval eval/data/crates/queries.jsonl "$bp48_dir/ablation" --model "$bp48_dir/model.json"
python3 -m cerag_eval.rank simulate "$bp48_dir/data.json" "$bp48_dir/interleaving.json" --now-ms 1796083200000
python3 -m cerag_eval.rank cluster "$bp48_dir/bundles" "$bp48_dir/clusters.json" --policy "$bp48_dir/policy.json" --key-file "$bp48_dir/key" --now-ms 1796083200000 --tasks-out "$bp48_dir/regression.jsonl"
```

## Verification

Use the host toolchain and serial Rust builds.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH CARGO_INCREMENTAL=0 CARGO_PROFILE_TEST_DEBUG=0
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-models -p cerag-tools -p cerag-server -p cerag-cli --all-targets -- -D warnings
cargo test --offline --locked -j 1 -p cerag-models -p cerag-tools -p cerag-server -p cerag-cli --no-fail-fast
cargo test --offline --locked -p cerag-core --test control_registry
cargo test --offline --locked -j 1 -p cerag-verify --no-fail-fast
CERAG_EVAL_CACHE=$(mktemp -d /tmp/bp48-eval-cache.XXXXXX) PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests
cargo test --offline --locked -j 1 -p cerag-cli --test index hybrid_snapshot_reuses_only_path_obfuscated_per_file_segments
cargo test --offline --locked -j 1 -p cerag-cli --test index an_explicit_local_ranker_promotion_reaches_search_and_rolls_back
cargo test --offline --locked -j 1 -p cerag-server --lib hybrid::tests
```

No control in `docs/security/controls.yaml` names BP-48. The control
registry passed. Python ran 97 tests with 96 passes and one skip. The
temporary evaluation cache makes the local Git fixtures writable in the
worker. The verifier suite passed all 41 tests, including the seeded corpus
and both pipeline tests. Formatting and Clippy passed. The publication and
promotion tests and four in-process hybrid tests passed on the final code.

The full touched-crate suite needs host facilities for several existing
integration targets. The first worker run counted 248 passes, 57 failures and
16 ignored tests. The second run counted 249 passes, 59 failures and 17
ignored tests. During that run, the path token format changed while Cargo was
building. The publication assertion then failed in the full run
and passed in a fresh focused build. An existing CLI verification test hit
a Git index lock collision and passed on an isolated retry. Some service suites return early without a configured test
service. The failure counts by crate are below.

| Crate | Existing targets requiring host facilities | Failures |
|---|---|---:|
| CLI | `buildenv`, `codemode`, `daemon`, `eval`, `index`, `observe` | 14 |
| Models | `contract`, `spend_cap` | 6 |
| Server | `fleet_pipeline`, `freshness`, `gitlab`, `object_store`, `operations`, `parity`, `permissions`, `pipeline` | 37 |

The isolated retry ran:

```sh
cargo test --offline --locked -j 1 -p cerag-cli --bin cerag v2_proposal_carries_the_plan_and_advisory_intent -- --test-threads=1
```

Repeat the full touched-crate command on the host. Run the new tests that
require loopback separately. Set the usual host test service variables
`CERAG_TEST_POSTGRES`, `CERAG_TEST_S3`, `CERAG_TEST_CA` and `CERAG_TEST_NATS`
for the corresponding live conformance targets.

```sh
cargo test --offline --locked -p cerag-server --lib hybrid_http_rejects_without_echoing_request_or_derived_data -- --ignored
cargo test --offline --locked -p cerag-cli --test index hybrid_pull_caches_only_proven_segments_over_http -- --ignored
cargo test --offline --locked -p cerag-server --test parity --test permissions --test pg_conformance --test bus -- --nocapture
```

## Host results

The orchestrator ran these on the host on 2026-12-05.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check`, and Clippy with `-D warnings` on `cerag-models`, `cerag-tools`, `cerag-server` and `cerag-cli` | Passed |
| Full suite: `cargo test --offline --locked --no-fail-fast -p cerag-models -p cerag-tools -p cerag-server -p cerag-cli` | 309 passed, 0 failed, 17 ignored. This includes the socket, watch and launcher targets that the worker could not run. |
| `cargo test --offline --locked -p cerag-core --test control_registry` | Passed |
| `PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests` | Passed, with 1 test skipped |
| `cargo test --offline --locked -p cerag-server --lib hybrid -- --include-ignored` | 5 passed, after the fix below |
| `cargo test --offline --locked -p cerag-cli --test index hybrid -- --include-ignored` | 2 passed. A pull of three files reused segments for 1/3: the held file. The modified and absent files received nothing. |

The first host run failed both loopback HTTP tests. `reqwest` is built with
`rustls-no-provider`, and the hybrid client was created without a TLS
configuration. So `cerag hybrid pull` panicked before sending a request. The
client now uses `cerag_connectors::tls::client_config`, as the other CERAG
HTTP clients do. The server test client does the same.

The live Postgres, S3 and NATS conformance suites were not configured. Without
their service variables they skip.
