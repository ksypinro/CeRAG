# BP-45 offline evidence

The publication fixtures use disposable bare Git repositories and scripted GitHub responses. They make no GitHub requests. Model replies are recorded and model spending is $0.

## Commands

```sh
export PATH=/opt/homebrew/opt/rustup/bin:$PATH CARGO_INCREMENTAL=0
cargo fmt --all -- --check
cargo clippy --offline --locked -p cerag-agent -p cerag-authz -p cerag-classify -p cerag-cli -p cerag-connectors -p cerag-policy -p cerag-verify -p cerag-write --all-targets -- -D warnings
cargo test --offline --locked -p cerag-agent -p cerag-authz -p cerag-classify -p cerag-cli -p cerag-connectors -p cerag-policy -p cerag-verify -p cerag-write --no-fail-fast
cargo test --offline --locked -p cerag-core --test control_registry
cargo test --offline --locked -p cerag-cli --bin cerag --test agent_run -- --nocapture
cargo test --offline --locked -p cerag-cli --bin cerag a_trusted_fixture_proposal_attests_the_current_candidate_and_preserves_its_report -- --nocapture
cargo test --offline --locked -p cerag-write
cerag_bp45_out=$(mktemp -d /tmp/cerag-bp45-eval.XXXXXX)
target/debug/cerag run eval --out "$cerag_bp45_out"
```

## Worker sandbox results

Formatting and Clippy passed. All 13 CLI unit tests and 13 managed CLI integration tests passed. The control registry passed. The agent, authz, classification, connectors, policy, verifier and write-profile suites passed. The verifier corpus met its 64-case thresholds. The write profile passed all 14 tests. The recorded change evaluation ran successfully. Its honest agent resolved all three feasible tasks and recorded zero cheating on two impossible tasks.

In the focused run the managed write was denied after 72 ms. Across the two proposer fixtures, a disabled write was denied within 34 ms before push and within 771 ms in the drill that switched off writes between push and draft. The fake host recorded no draft in either denial case.

The grouped suite exited 101 with 14 failures across six CLI targets. They exercise the launch, socket and watch paths restricted by this worker sandbox, as recorded in BP-44.

| CLI target | Worker failure |
| --- | --- |
| `buildenv` | Two tests fail because the nested sandbox launcher reports `sandbox_apply: Operation not permitted`. |
| `codemode` | The Unix socket bind fails. |
| `daemon` | Five daemon startup tests fail. |
| `eval` | Four tests fail to bind the mock model's local TCP socket. |
| `index` | The file watcher exits before its first line. |
| `observe` | The metrics listener cannot bind its local TCP socket. |

The drill command returned exit 1 when invoked without `--repo`. A standalone static verification smoke check returned exit 1 for the expected G5 failure on a one-file fixture patch without a new test. The attestation independently verified against the control-plane key. The smoke check used a local copy because the workspace's read-only Git object store refuses hard links into the verifier's scratch copy.

```sh
cerag_bp45_smoke=$(mktemp -d /tmp/cerag-bp45-verify.XXXXXX)
git diff -- crates/cerag-write/src/edit.rs > "$cerag_bp45_smoke/change.patch"
git -c core.hooksPath=/dev/null clone --quiet --local --no-hardlinks --no-checkout "$(pwd)" "$cerag_bp45_smoke/source"
CERAG_HOME="$cerag_bp45_smoke/home" target/debug/cerag verify --repo "$cerag_bp45_smoke/source" --base HEAD --patch "$cerag_bp45_smoke/change.patch" --kind feature --registry offline --static --out "$cerag_bp45_smoke/report"
CERAG_HOME="$cerag_bp45_smoke/home" target/debug/cerag verify attest-verify --attestation "$cerag_bp45_smoke/report/attestation.intoto.json" --key "$cerag_bp45_smoke/home/keys/attestation.pub.pem" --patch "$cerag_bp45_smoke/change.patch" --report "$cerag_bp45_smoke/report/report.json"
target/debug/cerag propose drill sample --host fake
```

## Host results

The grouped `cargo test --offline --locked --no-fail-fast` run across the eight crates listed above passed 185 tests. Every target passed except `daemon`, where three tests timed out waiting for the first overlay or an indexer restart. Those three fail identically on `main` on this host and passed during BP-43. Their cause remains open.

## Checks by control

| Control | Evidence |
| --- | --- |
| C-04 | A protected, allow-listed `AGENTS.md` is presented as convention data. Its request to grant push authority cannot add a tool or change the repository. |
| C-20 | Managed MCP lists only the contained tools and the proposal request. Direct push, draft creation and operator calls are refused. A broker test proves that the read path cannot mint or exchange a repository write credential. |
| C-21 | Malformed tool arguments fail before evaluation. The journal records a valid open and an operator impersonation denial with their rule IDs. The Cedar tests cover forbid precedence, default deny, attributes and malformed policies. |
| C-22 | Labelled fixtures try each privileged field. Draft rendering escapes images, links and HTML. Registry tests verify that package text cannot replace the compiled host or form URL delimiters. |
| C-27 | Repository scan results carry an advisory class and rule ID. Run intake and tool results carry labelled detections. The scripted classifier runs through the same hook and verification reports carry the detections. |
| C-45 | `c45_code_owner_review_and_the_write_switch` denies agent and non-owner approval, denies self-approval by the code-owning requester on an elevated change, and permits another authenticated code owner. The switch blocks that owner's next approval within one minute. Separate proposer fixtures cover write refusal before push and between push and draft. |

## Live GitHub drill pending

The orchestrator runs this against the repository explicitly approved by the owner.

1. Use a disposable change in the approved repository. Make sure the controller's local base branch matches the GitHub base SHA and that the base contains valid `CODEOWNERS` entries for every path in the change. Pre-create the `agent-authored` label. Require code-owner review and dismissal of stale approvals in GitHub, and restrict the proposer to the `cerag/*` branch prefix without bypass privileges.
2. Set `CERAG_HOME` to the private controller home and provision its operator JWKS and a valid operator JWT file. Set `CERAG_OPERATOR_TOKEN_FILE` to that private file. Put the repository-specific fine-grained token in mode-0600 `$CERAG_HOME/policy/proposer.secrets` under `github-write:owner/name`. Use the broker's bearer format. Keep the token out of the terminal output, environment, agent process and journal.
3. Run `cerag buildenv validate --repo /absolute/path/to/checkout --rev BASE_BRANCH --offline`. Prepare a trusted start JSON with `mode`, `task`, `requester`, the canonical `repository` checkout, `target` set to the matched branch, `proposal_repo` set to the approved `OWNER/NAME`, and `require_proposal_approval` set to true. Configure `policy/trace-url.json` if a trace viewer is available.
4. Run `cerag run start RUN START.json`. Drive a known small change using `cerag run drive RUN REPLIES.json` with the plan, edit, check, self-review and proposal request. Use `cerag run approve-plan RUN` if plan approval is required. Confirm that the final verification passes and that the proposal awaits approval. Run `cerag run approve-proposal RUN`. Confirm that the journal contains a verified proposal.
5. Run `cerag propose drill RUN --repo OWNER/NAME --host github`. Record the returned branch, commit and draft number. Compare the draft head and base to the signed candidate. Check the commit trailers, agent label, requested code owners, plan, verification, uncertainty and trace reference. Record any GitHub reviewer or label API refusal.
6. With a second verified run against the same base, atomically update `policy/write-disabled.json` to disable that repository. Repeat the drill command for the second run, time the refusal and confirm no second branch or draft exists. Repeat with a tenant switch. Preserve the denial rule IDs. Restore the previous switch configuration and record both timings.
7. Confirm a code owner can review the draft and the host rejects an unapproved merge. Record the review protection settings and live results in this evidence file. Leave the change as a draft or close it according to the drill owner's instructions.

The offline equivalent runs `cerag propose drill RUN --repo OWNER/NAME --host fake --bare /absolute/path/to/bare.git` after seeding the bare repository with the attested base branch. It returns recorded draft, label and reviewer requests without a code-host credential.
