# BP-46 local evidence

The checked fixtures are small dependency-free projects. Rust uses one library and Cargo test.
Python uses two files and a unittest. TypeScript and JavaScript share one npm project. The JavaScript
test uses Node's built-in runner. TypeScript adds a separate checked-in source file. These are
local rollout samples. BP-21's larger syntactic samples remain in [Graph accuracy](../../accuracy.md).

## Checks

```sh
export PATH=/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:$PATH CARGO_INCREMENTAL=0
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-buildenv -p cerag-link -p cerag-catalog -p cerag-tools -p cerag-cli --all-targets -- -D warnings
cargo test --offline --locked --no-fail-fast -p cerag-buildenv -p cerag-link -p cerag-catalog -p cerag-tools -p cerag-cli
cargo test --offline --locked -p cerag-core --test control_registry
cargo test --offline --locked -p cerag-catalog --test precise -- --nocapture
cargo test --offline --locked -p cerag-tools --test graph_tools
```

The catalog tests check the private-body cutoff, direct and transitive reverse dependencies, and
unchanged projects. The review tests cover public fields, trait implementations, exported macros,
long signatures and ancestor resolution configuration. They verify blob reuse, skip converted
checkout documents, attach fixture layers and fall back if a precise graph or provenance is missing
or incompatible. The graph tool tests cover lookup without SCIP locals and byte-for-byte response
compatibility with pre-BP-46 output after replacing run-specific identities.

## Agreement against the checked SCIP files

The comparison uses the exact byte position of the use and of its target definition. The ground
truth comes from the same SCIP files used to build the published graph. This measures ingestion
fidelity. Each expected pair has a definition inside the sample. The comparison excludes file-local
SCIP symbols, which do not become graph nodes. Agreement is matched pairs divided by the union of
observed and expected pairs. The
call column counts graph calls whose use and target both match SCIP. SCIP carries no call role,
so it supplies target agreement for these calls and no independent call recall.

| Sample | Documents | Matching pairs | Unexpected | Missed | Agreement | Calls matched |
|---|---:|---:|---:|---:|---:|---:|
| Rust library | 1 | 3 | 0 | 0 | 1.000 | 2/2 |
| Python library and unittest | 2 | 8 | 0 | 0 | 1.000 | 3/3 |
| JavaScript library and Node test | 2 | 7 | 0 | 0 | 1.000 | 3/3 |
| TypeScript arithmetic | 1 | 3 | 0 | 0 | 1.000 | 1/1 |

All three project layers attached from the existing SCIP files in the ingestion test. The regression
asserts at least 0.995 agreement for every language and in total. The fixtures matched 21/21 pairs.
The independent check is one Rust Analyzer LSP definition, which matched SCIP. Representative
compiler agreement and the GRA-026 attribution of evaluation failures remain open.

## Host indexer smoke test

```sh
cargo test --offline --locked -p cerag-cli --test precise pinned_host_indexers -- --ignored --nocapture
```

The installed Rust 1.99.0, Python 0.6.8 and TS/JS 0.6.2 indexers ran on copies of the checked
fixtures. On the orchestrator's host, the smoke test passed. Rust produced 1 document in
19,859 ms, Python 2 in 1,118 ms and TypeScript/JavaScript 3 in 1,188 ms.

## Production sandbox measurements

```sh
cargo test --offline --locked -p cerag-cli --test precise sandboxed_attachment_measurement -- --ignored --nocapture
cargo test --offline --locked -p cerag-cli --test precise sandboxed_incremental_measurement -- --ignored --nocapture
cargo test --offline --locked -p cerag-cli --test precise sandboxed_live_server_memory -- --ignored --nocapture
cargo test --offline --locked -p cerag-cli --test precise sandboxed_dirty_overlay_navigation -- --ignored --nocapture
cargo test --offline --locked -p cerag-cli --bin cerag local_language_servers_answer_fixture_requests -- --ignored --nocapture
```

The host validated all three root projects on the first run. Each attachment reported
`validated: true` and `build_not_validated`. The result was **0/3 attached**. The review fix removes
the trailing slash from the root project path and compares snapshot workspace paths as paths. A
portable regression now saves dependencies at the root validation path and restores them from the
precise project path.

**The post-fix host rerun attached 3 of 3 validated projects** (2026-11-29). Each attachment
then repeated as a no-op with 0 indexer runs and 0 documents written.

| Project | Indexer runs | Documents | Attachment | No-op |
|---|---:|---:|---:|---:|
| Rust | 1 | 1 | 3,630 ms | 197 ms |
| Python | 1 | 2 | 1,874 ms | 143 ms |
| TypeScript/JavaScript | 1 | 3 | 1,794 ms | 146 ms |

This meets the 90% attachment criterion on these three fixture projects only. They are small,
checked-in samples. Attachment on representative repositories remains open.

The host incremental test uses three separate Cargo projects: provider, client and independent.
Only client depends on provider. The test passed before and after the review fixes. The
first-run wall times were longer because rust-analyzer started cold.

| Case | Indexer runs | Documents re-ingested | Wall time before fixes | Wall time after fixes |
|---|---:|---:|---:|---:|
| Initial | 3 | 3 | 87,466 ms | 8,980 ms |
| No-op | 0 | 0 | 860 ms | 317 ms |
| Private body | 1 | 1 | 24,606 ms | 3,069 ms |
| Public signature | 2 | 2 | 53,091 ms | 5,728 ms |

The host sandboxed memory test passed in 5.07 seconds, and in 4.35 seconds after the fixes.
Dirty-overlay navigation passed in 12.40 seconds, and in 8.46 seconds after the fixes. The
post-fix indexer smoke test passed: Rust produced 1 document in 2,798 ms, Python 2 in 752 ms and
TypeScript/JavaScript 3 in 531 ms. The worker's nested Seatbelt launcher returned
`sandbox_apply: Operation not permitted` for sandbox-dependent tests.

In the direct stdio test, Rust Analyzer 1.99.0 agreed with SCIP on 1/1 definitions, the first call
to `increment` in `src/lib.rs` on line 6. Apple clangd 21.0.0 returned the expected definition and
hover in a two-function C fixture.

## Regression results

Formatting, Clippy for all five changed crates and the control registry passed. After the review
fixes, all three precise catalog tests and all ten graph tool tests passed. The root snapshot and
registry permission regressions passed. The graph tool golden test compares normalized response
bytes with outputs generated from BP-45 commit `f0d4136`. The tools contract remains 1.10.0.

The post-fix grouped worker run finished with 262 passed, 17 failed and 8 ignored. The failures
involved denied nested sandbox execution, local socket binding and file watching. They were in
catalog `embed` and CLI `buildenv`, `codemode`, `daemon`, `eval`, `index` and `observe`. The grouped
test command above can be rerun on the host.

The verification pipeline tests passed. The corpus smoke test for `clean-py-fix` returned Pass
with 2/2 reproduced verdicts. The full verifier corpus run remained in progress in the worker.

```sh
cargo test --offline --locked -p cerag-verify --test pipeline
CERAG_CORPUS_ONLY=clean-py-fix cargo test --offline --locked -p cerag-verify --test corpus -- --nocapture
cargo test --offline --locked -p cerag-verify --test corpus
cargo test --offline --locked -p cerag-tools --test definitions -- --nocapture
cargo test --offline --locked -p cerag-tools --lib
cargo test --offline --locked -p cerag-tools --doc
```
