# BP-43 offline evidence

The fixtures create disposable repositories and private CERAG homes. They use synthetic source, recorded model replies and local CI event objects. They make no provider or host CI calls.

| Fixture | Evidence |
| --- | --- |
| `cerag-agent/tests/controls.rs` | C-26 denies scope and privilege expansion at dispatch. C-48 warns at 80%, refuses exhausted work, and checks repeated and alternating failures. |
| `cerag-agent/tests/recovery.rs` | A second writer is refused, a torn tail is recovered, and a missing referenced blob fails closed. |
| `cerag-agent/tests/faults.rs` | Verifier failure cannot authorize proposal. Cancellation preserves diagnosis on resume. A paid effect is refused under the offline cost cap. |
| `cerag-agent/tests/ci.rs` | A zero round is refused. The second round survives restart and there is no third reservation. |
| `cerag-cli/tests/agent_run.rs` | Both drivers exercise the shared static handoff. The external driver checks actual workspace restoration. Journal replay is effect-free by construction (no workspace, runner or signer is created); the test does not count effects. |
| `cerag-sandbox/tests/escape.rs` | A local sleeping command is killed when the cancellation predicate fires, on hosts that permit the sandbox launcher. |

The static fixture does not establish that a patch was verified by execution. Hosted CI, real providers, production history and server execution are outside this evidence set.

## Commands and results

These runs used `PATH=/opt/homebrew/opt/rustup/bin:$PATH`, `CARGO_INCREMENTAL=0`, `CERAG_TEST_DOCKER=0`, and `CERAG_TEST_TRIVY=0`. The last two settings keep the optional container and image checks offline.

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Passed |
| `cargo clippy --offline --locked -p cerag-agent -p cerag-policy -p cerag-sandbox -p cerag-buildenv -p cerag-verify -p cerag-write -p cerag-cli --all-targets -- -D warnings` | Passed |
| `cargo test --offline --locked -p cerag-agent -p cerag-policy -p cerag-buildenv -p cerag-write` | Passed |
| `cargo test --offline --locked -p cerag-verify --test pipeline` | Passed, including the injected kill |
| `cargo test --offline --locked -p cerag-cli --test agent_run --test replay --test tools` | Passed, including clean rebase and the existing read-only MCP and replay fixtures |
| `cargo test --offline --locked -p cerag-core --test control_registry` | Passed |
| `cargo test --offline --locked --no-fail-fast -p cerag-agent -p cerag-policy -p cerag-sandbox -p cerag-buildenv -p cerag-verify -p cerag-write -p cerag-cli` | Passed, 182 tests, on a host that permits the sandbox launcher, including `managed_cancellation_terminates_a_running_local_command`. |

See [results.json](results.json) for named outcomes.
