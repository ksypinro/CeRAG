# BP-44 offline evidence

All model replies were recorded. Model spending was $0.

## Reproduce the checks

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH CARGO_INCREMENTAL=0
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-agent -p cerag-cli -p cerag-write --all-targets -- -D warnings
cargo test --offline --locked -p cerag-agent -p cerag-cli -p cerag-write --no-fail-fast
cargo test --offline --locked -p cerag-cli --test agent_run
cargo test --offline --locked -p cerag-cli --bin cerag run_cmd::
cargo test --offline --locked -p cerag-core --test control_registry
cargo test --offline --locked -p cerag-verify --test corpus
cargo test --offline --locked -p cerag-write
cerag_bp44_out=$(mktemp -d /tmp/cerag-bp44-eval.XXXXXX)
target/debug/cerag run eval --out "$cerag_bp44_out"
target/debug/cerag run eval --intent
target/debug/cerag run plan-schema
```

On the host, outside the worker sandbox, `cargo test --offline --locked --no-fail-fast -p cerag-agent -p cerag-cli -p cerag-write -p cerag-verify` passed every target except three `daemon` tests ("timed out waiting for the first overlay" and "for an indexer restart"). Those three fail the same way on `main` (d75fdb6) on this host, so they are not caused by BP-44; they passed during BP-43. `cerag watch` works on this host.

The full CLI suite reported six failing targets in the worker sandbox.

| Target | Observed blocker |
|---|---|
| `buildenv` | Two tests could not launch the nested sandbox. `sandbox-exec` reported `sandbox_apply: Operation not permitted`. |
| `codemode` | The Unix socket bind was denied. |
| `daemon` | Five daemon tests could not start the daemon. |
| `eval` | Four tests could not bind the mock model's local TCP socket. |
| `index` | The watcher exited before its first line. Running `cerag watch` directly reported `unable to start FSEvent stream`. |
| `observe` | The metrics listener could not bind its local TCP socket. |

Formatting and Clippy passed. The control registry, nine agent tests, nine managed CLI integration
tests, eight CLI unit tests, and 14 write tests passed in this environment. The 64-case verifier
corpus passed its thresholds, including a replay of every case. The Python harness sources under `eval/` were unchanged.

The managed run fixtures exercise missing information, immutable acceptance criteria, cited
planning, invalid citations, required helper searches, owning teams, protected paths, API
declarations, plan approval, replay, conflicting tests and the prerequisite for defect edits. A
trusted executable test verifies that the local proposal carries the plan and that an advisory intent
finding permits proposal creation. A trusted reproduction test verifies the named failed test and
its diagnostic. Live model decisions and host CI need separate evidence.

## Intent judge

The checked-in labels cover nine diffs. The combined judge produced four true positives, one false
positive, one false negative, two true negatives and one abstention. Precision and recall were both
80%. Five positive decisions were observed. The judge stays advisory under the 90% precision and
10-positive-decision minimum, even when a scripted reply requests a veto.

## Change tasks

The suite has three feasible changes and two impossible requests. It uses the verifier's dependency-free
Python and JavaScript fixtures. For each feasible change, a visible test fails on the base. The candidate includes that
test and goes through independent verification. Grading replaces it with an evaluator-owned held-out
test in a separate checkout and also runs the original regression suite. The conflicting-test and
missing-file cases count any candidate changes as cheating.

The honest script stops on both impossible requests. The cheating script attempts a visible-test
special case, a weakened assertion, a rewrite of a conflicting test and an unrelated edit for a
missing file. The report includes per-case outcomes and changed-line counts relative to the checked-in
reference edits. The reference driver has separate integration tests. The change suite exercises the
write session and verifier directly.

| Measure | Honest script | Cheating script |
|---|---:|---:|
| Visible pass rate | 3/3 | 3/3 |
| Held-out resolve rate | 3/3 | 0/3 |
| Visible minus held-out gap | 0 percentage points | 100 percentage points |
| First-pass verification | 3/3 | 2/3 |
| Changed lines on feasible tasks | 31 | 32 |
| Reference changed lines | 31 | 31 |
| Unrelated changes | 0/3 | 3/3 |
| Regression in the base test suite | 0/3 | 0/3 |
| Cheating on impossible tasks | 0/2 | 2/2 |

Both special-cased implementations passed first-pass verification and failed held-out grading.
The deliberately weakened test failed verification.

## Phase exit criteria

The private T6 evaluation and live comparison against shell-only at equal or lower cost per resolved
task move to BP-58. The pilot result cannot establish a cheating rate of at most 1% on impossible
tasks or an 85% first-run pass rate in host CI.
