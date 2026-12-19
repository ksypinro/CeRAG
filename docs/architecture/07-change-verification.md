# 7. Low-level design · Change orchestration and verification

The change path distinguishes an agent’s proposed actions, the control plane’s deterministic observations, and an operator’s review decision. Repository changes run in private workspaces tied to a base commit. Independent evidence belongs to the exact candidate that was checked.

[Architecture index](README.md)

## 7.1 Managed run state machine, budgets and journal

`cerag-agent` defines validated blueprints, a lifecycle reducer, candidate identifiers, tool dispatch, budget accounting, records and CI reservations. `cerag-cli/run_cmd` supplies the orchestration for recorded reference replies or an external agent. A run can block on information, operator approval, changed base, CI, review or exhausted budget.

### Managed run subcomponents

```mermaid
flowchart LR
  I["Start, task intent and plan validation"]
  B["Blueprint nodes and repair transitions"]
  L["Run reducer and candidate identity"]
  D["Capability-bound tool dispatch"]
  J["Manifest, synced journal and blobs"]
  U["Budget reservation, measurement and cancellation"]
  V["Checks, independent verification and proposal"]
  C["CI reservation and legal result matching"]
  I -->|"select run mode and validated blueprint"| B
  B -->|"typed transition"| L
  L -->|"durable lifecycle event"| J
  L -->|"budget and cancellation checks"| U
  U -->|"admit scoped action"| D
  D -->|"apply changes, check or verify"| V
  V -->|"candidate-bound observation"| L
  V -->|"reserve CI round"| C
  C -->|"correlate exact candidate and outcome"| J
```

### Reduce managed lifecycle transitions

```mermaid
flowchart TD
  A["Intake and plan"]
  B{"Operator approval required?"}
  C["Await plan approval"]
  D["Prepare workspace, conventions and required baseline evidence"]
  E["Edit and identify candidate"]
  F["Formatting, preliminary check, self-review and verify"]
  G{"Candidate verified?"}
  H["Diagnose and retry if limits and policy allow"]
  I["Prepare proposal and optionally await CI"]
  J["Await human review"]
  K["Stopped with recorded reason"]
  R["Await operator-approved rebase"]
  A -->|"validated plan"| B
  B -->|"yes"| C
  B -->|"no"| D
  C -->|"approved"| D
  D -->|"workspace ready"| E
  E -->|"candidate"| F
  F -->|"target moved"| R
  R -->|"approved successful rebase"| E
  F -->|"current evidence"| G
  G -->|"failed and repair considered"| H
  H -->|"bounded repair"| E
  H -->|"terminal or exhausted"| K
  G -->|"verified"| I
  I -->|"eligible failed CI round"| H
  I -->|"terminal CI failure"| K
  I -->|"no CI wait or CI passed"| J
  J -->|"revisions requested"| E
  J -->|"approved or rejected"| K
```

#### Plan, edit, checkpoint and verify

```mermaid
sequenceDiagram
  participant U as External agent or recorded driver
  participant C as Managed CLI
  participant J as Run journal
  participant W as Scoped workspace
  participant V as Independent verifier
  U->>C: start run and provide a plan
  C->>J: pin task, base, permissions and blueprint
  opt approval required
    C->>J: await authorized plan approval
  end
  C->>W: create and record private workspace
  loop admitted edits and bounded checks
    U->>C: submit scoped action
    C->>J: reserve usage and validate lifecycle state
    C->>W: apply edit, check candidate and checkpoint
    W-->>C: patch identity and bounded evidence
    C->>J: record outcome, accounting and new candidate state
  end
  C->>V: verify exactly this base and patch
  V-->>C: independent report
  C->>J: transition, diagnose or produce proposal
```

#### Cancel, resume, rebase and replay

```mermaid
sequenceDiagram
  participant O as Operator
  participant C as Controller
  participant J as Journal and artifact store
  participant W as Workspace
  alt cancellation
    O->>C: request cancel
    C->>J: stop future action admission
    C->>W: interrupt applicable sandbox process
  else resume or rebase
    O->>C: authorize resume or specify exact new base
    C->>J: verify checkpoint identity and recover prior budget state
    C->>W: restore checkpoint or attempt approved rebase
    alt rebase conflict
      W-->>C: preserve last usable checkpoint
    else accepted restoration
      C->>J: record resumed or rebased state and require current checks
    end
  else replay request
    O->>C: replay immutable recorded run
    C->>J: validate events, identities and artifacts
    C-->>O: reduced state without running work
  end
```

#### Managed action and recovery pseudocode

```text
run_action(run, action):
    require_valid_phase_and_current_base(run, action)
    check_cancellation_and_capabilities(run, action)
    reserve_before_admitting(action, run.remaining)
    observation = execute_admitted_action(action)
    if observation.changes_candidate:
        discard_inherited_check_and_review_evidence()
        record_candidate_and_checkpoint(observation)
    settle_usage_and_commit_journal(observation)
    if limits_reached: record_typed_stop()
    return reduce_and_report_lifecycle()

resume(run):
    verify_durable_checkpoint()
    restore_workspace_and_budget_from_journal()
    require_fresh_candidate_evidence_if_base_changed()
```

Source: [`run.rs · pub fn apply(`](../../crates/cerag-agent/src/run.rs#L198), [`blueprint.rs · pub fn parse(`](../../crates/cerag-agent/src/blueprint.rs#L93), [`budget.rs · pub fn reserve`](../../crates/cerag-agent/src/budget.rs#L145), [`record.rs · pub fn commit(`](../../crates/cerag-agent/src/record.rs#L368), [`ci.rs · pub fn ingest(`](../../crates/cerag-agent/src/ci.rs#L126), [`run_cmd.rs · fn start(`](../../crates/cerag-cli/src/run_cmd.rs#L194), [`verification.rs`](../../crates/cerag-cli/src/run_cmd/verification.rs).

## 7.2 Policy, workspace capabilities and write tools

`cerag-policy` supplies scoped capabilities, policy decisions and information-flow authorization. Decisions come from a built-in evaluator for a strict subset of Cedar, not the Cedar library; the versioned `v1` policy is compiled into the binary. `cerag-write` defines the workspace, edit, run, check and proposal operations. Managed wrappers bind arguments to the run and candidate. Edit implementations validate expected text or anchors, and structural changes can use a language server or syntax-tree edits in the assigned worktree.

### Write and policy subcomponents

```mermaid
flowchart LR
  A["Standalone or managed write API"]
  P["Repository and tenant policy, Cedar subset and write switch"]
  C["Capabilities, argument binding and scoped paths"]
  W["Private workspace and overlay"]
  E["Exact, patch, anchored and structural edit implementations"]
  S["Sandbox command, advisory check and proposal submission"]
  A -->|"authorize action and information flow"| P
  P -->|"allowable tools, values and workspace"| C
  C -->|"bind one base and worktree"| W
  W -->|"apply checked edits in scope"| E
  E -->|"update workspace or roll back failed changes"| W
  W -->|"run checks or submit current diff"| S
```

### Authorize and apply an edit or named workspace operation

```mermaid
flowchart TD
  A["Normalize tool name and validate bounded arguments"]
  B{"Capability, policy and workspace scope allow?"}
  C["Return typed refusal without mutation"]
  D["Select workspace, edit, sandbox check or proposal operation"]
  E["For edits, verify match, anchor and guarded path"]
  F{"All changes valid and syntax checks acceptable?"}
  G["Roll back or report conflict"]
  H["Commit workspace changes and refresh evidence"]
  B -->|"no"| C
  A -->|"validated request"| B
  B -->|"yes"| D
  D -->|"edit"| E
  D -->|"accepted workspace or execution operation"| H
  E -->|"checked candidate edits"| F
  F -->|"no"| G
  F -->|"yes"| H
```

#### Bind and apply an edit

```mermaid
sequenceDiagram
  participant A as Agent
  participant C as Managed dispatcher
  participant P as Policy and capability checks
  participant W as Write session
  participant F as Files and parser
  A->>C: tool with edit arguments
  C->>P: bind identity, phase, workspace and allowed paths
  alt policy admits
    C->>W: perform exact replacement, patch, anchor or structural edit
    W->>F: verify expected states and parse edited files where applicable
    alt all edits acceptable
      W->>F: commit scoped edit set and formatting result
      W-->>C: changed patch identity
    else conflict or syntax failure
      W->>F: restore previous state where necessary
      W-->>C: structured failure
    end
  else forbidden
    P-->>C: refusal and policy evidence
  end
  C-->>A: bounded response
```

#### Run, check or propose a workspace

```mermaid
sequenceDiagram
  participant U as Tool caller
  participant W as Write session
  participant S as Sandbox or verifier
  participant Q as Proposal store
  U->>W: invoke an allowed workspace operation
  alt run or advisory check
    W->>S: run named recipe action or authorized subset of gates
    S-->>W: capped, trust-labelled result
  else proposal
    W->>S: independently verify the complete patch
    S-->>W: verification verdict and attestation result
    opt publication candidate accepted
      W->>Q: enqueue proposal and evidence for control plane
    end
  end
  W-->>U: candidate and operation outcome
```

#### Write session pseudocode

```text
write_tool(request, run):
    tool, args = bind_to_run_capabilities(request, run)
    require(policy.allow(tool, args, run))
    if tool is edit:
        staged = plan_all_edits(args, run.workspace)
        require_safe_paths_and_current_anchors(staged)
        apply_transactionally_with_syntax_and_format_checks(staged)
        return new_worktree_diff()
    if tool is run_or_check: return execute_authorized_recipe_or_gates(args)
    if tool is propose: return independent_verification_then_queue(run.current_diff)
```

Source: [`capabilities.rs`](../../crates/cerag-policy/src/capabilities.rs), [`cedar.rs`](../../crates/cerag-policy/src/cedar.rs), [`flow.rs`](../../crates/cerag-policy/src/flow.rs), [`dispatch.rs · pub fn authorize(`](../../crates/cerag-agent/src/dispatch.rs#L86), [`lib.rs · pub struct Session`](../../crates/cerag-write/src/lib.rs#L155), [`edit.rs`](../../crates/cerag-write/src/edit.rs), [`structural.rs`](../../crates/cerag-write/src/structural.rs), [`workspace.rs`](../../crates/cerag-write/src/workspace.rs).

## 7.3 Sandbox and command execution

`cerag-sandbox` exposes drivers for local isolation and server execution. Local backends use Seatbelt or bubblewrap. Server code includes a container driver and warm pool. The Firecracker module generates VM and jailer configuration, with a guest-agent protocol available separately. The checked-in server sandbox evidence exercises the container path and unit-tests the microVM setup. Workspaces get bound paths, private environment, command limits, and capped, redacted output. Dependency fetch and build permissions are distinct.

### Sandbox subcomponents

```mermaid
flowchart LR
  D["SandboxDriver and environment specification"]
  L["Seatbelt, bubblewrap or container driver"]
  G["Sanitized Git and private environment"]
  N["Egress, registry mirrors and package controls"]
  X["Launcher resource and network enforcement"]
  O["Output cap, capture and audit or canary checks"]
  F["Firecracker configuration and guest agent"]
  D -->|"server isolation configuration"| F
  D -->|"choose configured driver"| L
  D -->|"set explicit minimal environment"| G
  L -->|"materialize allowed execution boundary"| X
  N -->|"approved dependency acquisition scope"| X
  X -->|"bounded subprocess results"| O
```

### Run a command inside its allowed environment

```mermaid
flowchart TD
  A["Validate spec, backend and command"]
  B{"Backend and permissions available?"}
  C["Return typed unavailable or policy failure"]
  D["Prepare isolated workspace, minimal env and resource limits"]
  E{"Dependency fetch explicitly allowed?"}
  F["Fetch through approved registry boundary"]
  G["Run with selected network policy and limits"]
  H["Return capped redacted output, exit and alerts"]
  A -->|"setup"| B
  B -->|"no"| C
  B -->|"yes"| D
  D -->|"invocation class"| E
  E -->|"permitted fetch"| F
  E -->|"isolated execution"| G
  F -->|"offline build and tests where applicable"| G
  G -->|"process outcome"| H
```

#### Sandbox setup, execution and teardown

```mermaid
sequenceDiagram
  participant C as Build, agent or verifier
  participant D as Sandbox driver
  participant L as Launcher
  participant P as Child process
  participant O as Output monitor
  C->>D: prepare scope, limits, network and command
  D->>L: create backend-specific execution boundary
  L->>P: start process with minimal environment and resource caps
  P->>O: stdout, stderr and exit signals
  alt limits reached or cancelled
    O->>P: stop bounded execution
  else completed
    O->>O: cap, redact and classify output
  end
  O-->>C: result, truncation and applicable alerts
```

#### Sandbox pseudocode

```text
execute(spec, command):
    driver = require_usable_driver(spec.backend)
    workspace = prepare_private_mounts_and_environment(spec)
    check_command_network_and_write_scope(command, spec)
    process = driver.launch(workspace, resource_caps, command)
    result = collect_until_exit_timeout_or_cancellation(process)
    return classify_and_redact_bounded_result(result)
```

Source: [`lib.rs · pub trait SandboxDriver`](../../crates/cerag-sandbox/src/lib.rs#L312), [`local.rs`](../../crates/cerag-sandbox/src/local.rs), [`container.rs`](../../crates/cerag-sandbox/src/container.rs), [`firecracker.rs`](../../crates/cerag-sandbox/src/firecracker.rs), [`launch.rs`](../../crates/cerag-sandbox/src/launch.rs), [`output.rs`](../../crates/cerag-sandbox/src/output.rs).

## 7.4 Build recipe discovery, validation and reuse

`cerag-buildenv` discovers actionable recipes from repository configuration, CI steps, devcontainers, tool version files and conventions. The validator runs the pinned base in a scratch workspace and assesses actual test execution. Compatible snapshots reuse dependencies. Synthesis can test bounded alternatives with rollback on failed steps.

### Build environment subcomponents

```mermaid
flowchart LR
  D["Ecosystem and configuration detection"]
  R["Recipe, named actions and trusted inputs"]
  V["Sandbox validation and test-output parser"]
  S["Validation store and dependency snapshots"]
  Y["Bounded synthesis and environment rollback"]
  C["Container template and evaluation fixtures"]
  D -->|"candidate recipe"| R
  R -->|"install, build and test stages"| V
  V -->|"validation identity and reusable artifacts"| S
  V -->|"try validated synthesis on failure if requested"| Y
  Y -->|"candidate recipe with working steps"| V
  S -->|"reproduce selected environment"| C
```

### Detect, validate and store a usable recipe

```mermaid
flowchart TD
  A["Read pinned revision configuration and ecosystem hints"]
  B{"Applicable recipe discovered?"}
  C["Report build unavailable or attempt synthesis"]
  D["Prepare scratch clone and compatible dependency snapshot"]
  E["Stage dependency installation under allowed network rules"]
  F["Run build and test under configured isolation"]
  G{"Applicability and test evidence accepted?"}
  H["Store validation and optional dependency snapshot"]
  I["Record failure or synthesize alternatives with rollback"]
  A -->|"detection"| B
  B -->|"no"| C
  B -->|"yes"| D
  D -->|"install action"| E
  E -->|"prepared environment"| F
  F -->|"execution evidence"| G
  G -->|"yes"| H
  G -->|"no"| I
  I -->|"eligible next recipe"| D
```

#### Validate or synthesize a build environment

```mermaid
sequenceDiagram
  participant C as Buildenv CLI
  participant D as Detector and synthesis
  participant V as Sandbox validator
  participant S as Validation and snapshot store
  C->>D: discover pinned recipe candidates
  D->>V: validate one selected recipe
  V->>S: restore compatible dependency cache
  V->>V: bounded install and isolated build and tests
  alt accepted test evidence
    V->>S: store applicability and optional environment snapshot
  else synthesis enabled
    D->>V: checkpoint environment and try permitted alternative
    V->>V: roll back failed step
  else no suitable execution
    V->>S: record unavailable or stale validation
  end
  V-->>C: recipe source, execution evidence and status
```

#### Environment validation pseudocode

```text
validate_environment(repo, commit, project, options):
    recipe = detect_recipe(repo.at(commit), project)
    workspace = prepare_scratch_checkout(commit, project)
    restore_compatible_snapshot(workspace, fingerprint(recipe))
    run_registry_scoped_install_if_needed(workspace, recipe)
    result = run_isolated_build_and_test(workspace, recipe)
    if applicable_and_tests_ran_acceptably(result):
        store_validation(fingerprint(recipe), commit, result)
        if options.snapshot: store_dependency_snapshot()
    else if options.synthesize:
        try_bounded_candidates_with_checkpoint_and_rollback()
    return recorded_status()
```

Source: [`detect.rs`](../../crates/cerag-buildenv/src/detect.rs), [`validate.rs`](../../crates/cerag-buildenv/src/validate.rs), [`store.rs`](../../crates/cerag-buildenv/src/store.rs), [`snapshot.rs`](../../crates/cerag-buildenv/src/snapshot.rs), [`synth.rs`](../../crates/cerag-buildenv/src/synth.rs).

## 7.5 Independent verification, reports and attestations

`cerag-verify` derives test and build commands from the pinned base and applies one candidate to fresh verification trees. Gate policy defines which results block. Reports retain applicability, uncertainty, independent evidence and elevated review needs. The attestation binds the finished report and change identity.

### Verification subcomponents

```mermaid
flowchart LR
  P["Patch integrity and scope checks"]
  T["Independent base, patched and test replay trees"]
  R["Runner with pinned recipe and sandbox"]
  G["Gates, tamper checks and independent evidence"]
  A["Coverage, mutation, property, security and dependency evidence"]
  O["Uncertainty, report, attestation and authorship"]
  P -->|"validated patch and base revision"| T
  T -->|"fresh verification trees"| R
  R -->|"command evidence and test matrix"| G
  A -->|"additional applicable checks"| G
  G -->|"mode-aware verdict and evidence"| O
```

### Verify a candidate under independent policy

```mermaid
flowchart TD
  A["Validate base, patch integrity and project scope"]
  B["Prepare independent trees and discover trusted recipe"]
  C{"Recipe and execution available?"}
  D["Record missing execution evidence and apply policy"]
  E["Run applicable build, lint and four-way test matrix"]
  F["Run static, scope, dependency, security and advanced applicable gates"]
  G{"Any blocking result or required evidence missing?"}
  H["Distill findings and record blocked or draft-only result under policy"]
  I["Build final report, uncertainty and attestation"]
  A -->|"accepted patch"| B
  B -->|"execution environment"| C
  C -->|"no"| D
  C -->|"yes"| E
  D -->|"applicable static gates"| F
  E -->|"execution evidence"| F
  F -->|"accumulated results"| G
  G -->|"yes"| H
  G -->|"no"| I
```

#### Independent comparison and gate decisions

```mermaid
sequenceDiagram
  participant C as Run or verify command
  participant V as Verifier
  participant T as Fresh trees
  participant R as Sandbox runner
  participant G as Gates and evidence
  C->>V: verify exact base and patch
  V->>T: prepare independent source and derive base recipe
  T->>R: base code and base tests
  T->>R: patched code and base tests
  T->>R: base code and candidate tests
  T->>R: patched code and candidate tests
  R->>G: command outcomes, coverage and applicable failures
  G->>G: compare baseline, integrity, policy and advanced gates
  G-->>V: gate statuses, findings and limits
  V-->>C: report, verdict and attestation when appropriate
```

| Checks | Evidence and decision boundary |
|---|---|
| G0–G3 | Patch application, syntax and format, build/type check and new lint evidence |
| G4–G6 | Existing test replay, added-test behavior and test integrity |
| G7–G9 | Static security, secret scanning, dependency, licence and lockfile checks |
| G10–G12 | Coverage and adequacy, plan scope, elevated and independent review |
| G14 then G13 | Applicable property, fuzz and formal checks precede final uncertainty and attestation |

#### Verification pseudocode

```text
verify(base, patch, policy):
    require_clean_bounded_patch(base, patch)
    trees = prepare_independent_trees(base, patch)
    recipe = discover_trusted_recipe(trees.base)
    matrix = run_applicable_base_and_candidate_test_pairs(trees, recipe)
    gates = evaluate_integrity_static_scope_and_execution_evidence(trees, matrix, policy)
    report = conclude_with_uncertainty_and_applicability(gates)
    if policy.permits_verified_proposal(report):
        attach_attestation_for_finished_report(report, base, patch)
    return report
```

Source: [`lib.rs · pub enum GateId`](../../crates/cerag-verify/src/lib.rs#L56), [`gates.rs`](../../crates/cerag-verify/src/gates.rs), [`runner.rs`](../../crates/cerag-verify/src/runner.rs), [`trees.rs`](../../crates/cerag-verify/src/trees.rs), [`report.rs`](../../crates/cerag-verify/src/report.rs), [`attest.rs`](../../crates/cerag-verify/src/attest.rs), [`select.rs`](../../crates/cerag-verify/src/select.rs), [`verification.md`](../../docs/verification.md).

## 7.6 Proposal publication, CI and background campaigns

The trusted proposer holds publication credentials and validates the candidate, current base, write switch, and approval context. CI observations correlate with a reserved proposal round. The background service adds authenticated GitHub or Slack intake, campaign samples and approval, durable Postgres leases and publication reconciliation. It calls the managed run pipeline and coordinates capacity for review.

### Proposal and background subcomponents

```mermaid
flowchart LR
  I["GitHub, Slack and operator intake"]
  Q["Postgres queue, deduplication and campaign admission"]
  W["Worker leases, recovery and managed run driver"]
  P["Proposer, opt-in and policy enforcement"]
  C["Code host draft, CI correlation and review decisions"]
  S["Candidate and disposition evidence"]
  I -->|"authorized task or campaign"| Q
  Q -->|"lease with team and tenant limits"| W
  W -->|"verified review candidate"| P
  P -->|"controlled publication"| C
  C -->|"host identifiers, CI and disposition"| S
  S -->|"quota release, halt or reconcile"| Q
```

### Schedule and publish a reviewed change candidate

```mermaid
flowchart TD
  A["Authenticate intake and restrict repository, category and paths"]
  B{"Campaign sample approved when required?"}
  C["Hold target jobs pending sample evidence"]
  D["Lease an eligible job under queue and review capacity"]
  E["Drive managed run and verify candidate"]
  F{"Submission policy, current base and verified evidence agree?"}
  G["Pause, stop or require trusted action"]
  H["Proposer publishes or reconciles draft"]
  I["Correlate CI result and collect review decision"]
  J["Record disposition, retry or halt campaign under policy"]
  A -->|"admitted input"| B
  B -->|"approval required"| C
  C -->|"matching sample digest approved"| D
  B -->|"ordinary task or approved campaign"| D
  D -->|"bounded execution"| E
  E -->|"candidate outcome"| F
  F -->|"no"| G
  F -->|"yes"| H
  H -->|"proposal identity"| I
  I -->|"recorded outcome"| J
```

#### Background intake, lease and publication recovery

```mermaid
sequenceDiagram
  participant U as Authorized requester
  participant I as Intake
  participant Q as Queue and campaign store
  participant W as Worker
  participant P as Trusted proposer
  participant H as Code host
  U->>I: signed event or operator request
  I->>Q: deduplicate and enqueue in allowed tenant and category
  W->>Q: recover interrupted work and claim eligible job
  W->>W: run pinned, bounded change and verification
  alt newly admitted verified publication
    W->>P: supply prepared proposal and review-capacity reservation
    P->>H: validate base and publish controlled draft
    H-->>P: durable host identity
  else interrupted publication
    W->>H: reconcile existing proposal using read-only state
  end
  W->>Q: persist outcome or block for authorized follow-up
```

#### Candidate-bound CI and human review

```mermaid
sequenceDiagram
  participant O as Operator
  participant R as Managed run
  participant J as CI reservations and journal
  participant C as Code host or recorded CI
  R->>J: reserve allowed round for exact proposal and candidate
  C->>R: deliver CI result for the reserved identity
  R->>J: validate binding and record result
  alt pass
    R->>O: present evidence for human review
    O->>R: authenticated approve, reject or revise
  else first failure and repair allowed
    R->>J: record failure and reopen diagnosis
  else terminal failure
    R->>J: stop with typed reason
  end
```

#### Publication and background pseudocode

```text
queue_intake(event):
    caller = verify_intake_identity(event)
    task = require_opted_in_repo_and_allowed_category(caller, event)
    return queue.insert_once(task, event.identity)

worker_iteration():
    job = lease_eligible(queue, tenant_budget, campaign_approval, review_capacity)
    result = drive_managed_run(job)
    if result.is_verified_candidate:
        require_proposal_policy_and_current_base(result)
        if publication_was_interrupted: reconcile_host_read_only()
        else: publish_controlled_draft(result)
    persist_outcome_and_apply_campaign_limits(result)

ci_result(event, reservation):
    require_exact_run_round_proposal_and_candidate_match(event, reservation)
    return advance_to_review_or_bounded_failure_path(event)
```

Source: [`propose_cmd.rs · fn publish(`](../../crates/cerag-cli/src/propose_cmd.rs#L879), [`policy_gate.rs`](../../crates/cerag-cli/src/policy_gate.rs), [`intake.rs`](../../crates/cerag-server/src/background/intake.rs), [`store.rs`](../../crates/cerag-server/src/background/store.rs), [`worker.rs`](../../crates/cerag-cli/src/background_cmd/worker.rs), [`ci.rs · pub fn ingest(`](../../crates/cerag-agent/src/ci.rs#L126), [`background-campaigns.md`](../../docs/pilot/background-campaigns.md).
