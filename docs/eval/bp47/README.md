# BP-47 runtime evidence

## Test selection

The labelled set contains three indirect paths. Python selects a function through
a computed attribute, JavaScript uses a dynamic module and export name, and Rust
uses a function pointer. Each target has one labelled test identity. Python
uses one selected test, JavaScript samples a two-case test file as one result,
and Rust uses one integration test selector.
The test first queries the syntactic graph. It then attaches coverage from the
executed fixtures and inferred Python call reports and repeats the same tool calls.

| Tool | Evidence | True positive | False positive | False negative | Recall | Precision |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `tests` | Static | 0 | 0 | 3 | 0/3 | undefined (0/0) |
| `tests` | Runtime added | 3 | 0 | 0 | 3/3 | 3/3 |
| `impact` | Static | 1 | 0 | 2 | 1/3 | 1/1 |
| `impact` | Runtime added | 3 | 0 | 0 | 3/3 | 3/3 |

The labels were written alongside the fixture code. These results measure the
three local examples, with trusted fixtures run using the host test runner.
The post-review rerun produced the same counts. JavaScript's label was already
file-level, and the inferred coverage edges still select the three labelled tests.
They leave private-set recall and pilot owners' service-link review open.
T5 debugging with CI data remains open under the $20 cap. Model spending was $0.

```sh
export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH CARGO_INCREMENTAL=0
cargo test --offline --locked -p cerag-cli --test runtime three_language_test_selection -- --ignored --nocapture
```

## Tool contract

The owner approved discovery-only `builds` on 2026-11-30. Progressive discovery
lists exactly the eight non-core tools in `full` plus `builds`. The test checks
the names at all three detail levels. The full profile has sixteen tools.
The manifest, envelope schema, Python and TypeScript SDKs and SDK skill
come from tools version 1.11.0. Three labelled queries cover `builds`. The estimator counted about 2,993 tokens
for eight core tools. Discovery ranked the labelled tool first on 21 of 34
non-core queries and in the top three on 30 of 34.

```sh
UPDATE_GOLDEN=1 cargo test --offline --locked -p cerag-tools --test definitions --no-fail-fast
UPDATE_GOLDEN=1 cargo test --offline --locked -p cerag-tools --lib codemode::tests
cargo test --offline --locked -p cerag-tools --test definitions --test disclosure -- --nocapture
```

## Regression checks

```sh
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-core -p cerag-sandbox -p cerag-link -p cerag-catalog -p cerag-connectors -p cerag-tools -p cerag-verify -p cerag-cli --all-targets -- -D warnings
CARGO_PROFILE_TEST_DEBUG=0 CARGO_NET_OFFLINE=true cargo test --offline --locked -j 1 -p cerag-core -p cerag-sandbox -p cerag-link -p cerag-catalog -p cerag-connectors -p cerag-tools -p cerag-verify -p cerag-cli --no-fail-fast
cargo test --offline --locked -p cerag-core --test control_registry
cargo test --offline --locked -p cerag-cli --test ci
cargo test --offline --locked -p cerag-catalog --lib services:: --no-fail-fast
cargo test --offline --locked -p cerag-connectors --lib ci::
cargo test --offline --locked -p cerag-tools --test bp47 --test graph_tools --no-fail-fast
```

Formatting, Clippy across all eight touched crates and the control registry
passed. The focused CLI test passed after rendering CI metadata as
single-line text and replacing externally supplied citation text with a
stable digest. The first parallel full-suite attempts ran out of disk space
during linking. Removing superseded build outputs and using `-j 1` let the
suite run.

Before the review fixes, the serial full-suite run finished with 381 passed, 32 failed and 11 ignored.
That run passed the full verifier corpus, both verifier pipeline tests, the
graph golden tests and the tool contract. The 32 failures are in the existing
host-dependent targets below.

| Crate and targets | Failed | Worker restriction |
| --- | ---: | --- |
| Catalogue `embed` | 3 | Mock provider socket binds denied |
| CLI `buildenv`, `codemode`, `daemon`, `eval`, `index`, `observe` | 14 | Nested launcher, local sockets and file watching |
| Sandbox mirror unit test and `escape` | 15 | Local sockets and nested launcher |

The focused checks cover local CLI ingestion and both CLI entry points for
`builds`, the five report formats, extractor and plugin fixtures, hosted CI
response replays, schema-first and topic links across languages, runtime
attachment and diff mapping. The graph tests include BP-46's byte-for-byte
syntactic output and precise edge behaviour.

## Host checks

The orchestrator ran these on the host on 2026-11-30, after the review fixes.

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check`, and Clippy with `-D warnings` on all eight touched crates | Passed |
| `cargo test --offline --locked -p cerag-cli --test runtime -- --ignored --nocapture --test-threads 1` | 2 passed: `sandboxed_python_attachment` and `three_language_test_selection`. The latter repeated the counts above. |
| `cargo test --offline --locked --no-fail-fast` across `cerag-core`, `cerag-sandbox`, `cerag-link`, `cerag-catalog`, `cerag-connectors`, `cerag-tools`, `cerag-verify` and `cerag-cli` | 418 passed, 0 failed, 11 ignored. This includes the verifier corpus, the daemon, `embed`, `escape` and the other targets the worker could not run. |
| `cargo test --offline --locked -p cerag-core --test control_registry` | Passed |

The host-only launcher test uses a trusted Python fixture and an offline
build environment. In the worker, build validation failed with Seatbelt's
`sandbox_apply: Operation not permitted`. On the host it passes.

```sh
cargo test --offline --locked -p cerag-cli --test runtime sandboxed_python_attachment -- --ignored --nocapture
```


The existing failures reproduced worker restrictions on local socket binding,
nested sandbox execution and file watching. Rerun the affected targets on the
host.

```sh
cargo test --offline --locked -p cerag-catalog --test embed
cargo test --offline --locked -p cerag-cli --no-fail-fast \
  --test buildenv --test codemode --test daemon --test eval --test index --test observe
cargo test --offline --locked -p cerag-sandbox --lib mirror::tests::pages_are_rewritten_files_cached_and_credentials_stay_upstream
cargo test --offline --locked -p cerag-sandbox --test escape
```


## Review fixes

- In-process Python traces and coverage are inferred. A plausible injected call
  stays a report, and a claimed callee that does not identify a definition is
  dropped. Node samples require a file-level test identity.
- Schema annotations alone are inferred declarations. Literal HTTP calls need
  a corroborating registration for a resolved link. A resolved link for one
  call leaves unrelated calls from the same client eligible for literal matching.
  All five framework fixtures exercise registrations inside comments and strings.
  The service integration test also checks a shadowed Go handler.
- CI history and builds flag suspected injection in returned CI text.
  The builds test checks run, job, step and failing-test names without a log.
  Repository components are validated and encoded, and first sync after a
  GitHub retry retains both the failed and successful attempts. A listing over
  the attempt bound fails before fetching jobs.
