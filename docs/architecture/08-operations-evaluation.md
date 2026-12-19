# 8. Low-level design · Operations, integration and evaluation

The repository includes control schemas, telemetry and evaluation shared across the runtime components, plus assembly and verification for development and release. These parts are required to understand how controls are activated, changes are measured, and evidence is collected.

[Architecture index](README.md)

## 8.1 Shared contracts and configuration

`cerag-core` holds revisioned repository configuration, the flag registry and scoped precedence, trust classification, budget and CI event primitives, and stable source anchors. Languages and rules are versioned assets compiled in or loaded through their respective registries.

### Shared configuration subcomponents

```mermaid
flowchart LR
  C["RepoConfig and generated configuration schema"]
  F["Flag registry, scope and safe defaults"]
  R["Checked-in language packs and classification or context rules"]
  T["Trust classes and permitted flow values"]
  B["Budget, CI identity and source anchor types"]
  K["CLI config check and runtime composition"]
  C -->|"parsed and validated config"| K
  F -->|"eligible feature overrides"| K
  R -->|"extractor and policy rule identities"| K
  T -->|"trust values across boundaries"| K
  B -->|"shared execution and citation contracts"| K
```

### Validate configuration and apply versioned settings

```mermaid
flowchart TD
  A["Parse configuration or build schema"]
  B{"Configuration and controls valid?"}
  C["Emit diagnostic with source"]
  D["Resolve allowed overrides according to scope"]
  E["Determine runtime and index-affecting settings"]
  F["Use settings and include relevant identity in artefacts"]
  A -->|"schema, flags and validation"| B
  B -->|"invalid"| C
  B -->|"valid"| D
  D -->|"precedence"| E
  E -->|"selected scope and versions"| F
```

#### Config checking and runtime resolution

```mermaid
sequenceDiagram
  participant O as Operator or CLI
  participant C as RepoConfig
  participant F as Flag registry
  participant E as Engine, ingest or controller
  O->>C: validate configuration and collect issues
  C->>F: resolve named controls and accepted scopes
  F-->>C: effective values or errors
  alt valid and used at runtime
    C->>E: apply recognized settings and source trust tags
    E->>E: incorporate relevant versions into index or run identity
  else config check only
    C-->>O: schema or validation diagnostics
  end
```

#### Shared configuration pseudocode

```text
resolve_settings(config, operator_context):
    settings = parse_and_validate_known_keys(config)
    flags = resolve_scoped_registry_flags(settings, operator_context)
    index_inputs = select_index_affecting_values(flags)
    return resolved_settings(settings, flags, index_inputs)
```

Source: [`config.rs`](../../crates/cerag-core/src/config.rs), [`flags.rs`](../../crates/cerag-core/src/flags.rs), [`trust.rs`](../../crates/cerag-core/src/trust.rs), [`anchor.rs`](../../crates/cerag-core/src/anchor.rs), [`budget.rs`](../../crates/cerag-core/src/budget.rs), [`ci.rs`](../../crates/cerag-core/src/ci.rs), [`config_cmd.rs`](../../crates/cerag-cli/src/config_cmd.rs).

## 8.2 Telemetry, flight recording, costs and service objectives

`cerag-telemetry` provides tracing setup and context, named metrics, redaction, an optional flight recorder, cost ledger, showback and SLO checks. A private run bundle captures replayable material when enabled. The daemon’s bounded ring holds recent structured events and decisions. Authenticated hosted operations restrict run-bundle recording.

### Observability subcomponents

```mermaid
flowchart LR
  S["Structured spans, events and trace context"]
  R["Redaction and content boundary"]
  F["Flight recorder ring, bundles and decision capture"]
  M["Metric counters, histograms and gauges"]
  B["Cost ledger, budget and showback"]
  O["SLO engine, Prometheus and Grafana"]
  E["Debug, observe, issue finder and replay"]
  S -->|"typed operational attributes"| R
  R -->|"allowed event and decision data"| F
  S -->|"operation observations"| M
  B -->|"metered model and server costs"| M
  M -->|"local or hosted objectives"| O
  F -->|"private evidence and replay inputs"| E
```

### Observe a request or model call

```mermaid
flowchart TD
  A["Start operation span and inherit valid trace context"]
  B["Emit typed stage observations and metrics"]
  C{"Recording mode?"}
  D["Append bounded ring records"]
  E["Write private bundle records and eligible cassette entries"]
  F["Evaluate metrics, costs and SLO thresholds"]
  G["Report diagnostics, export telemetry or replay"]
  A -->|"operation start"| B
  B -->|"observations"| C
  C -->|"ring only"| D
  C -->|"permitted bundle"| E
  C -->|"recording disabled"| F
  D -->|"metric rollup"| F
  E -->|"metric rollup"| F
  F -->|"operator or evaluator"| G
```

#### Trace, budget and diagnostic capture

```mermaid
sequenceDiagram
  participant C as CLI, pipeline or tool
  participant T as Telemetry
  participant B as Cost ledger
  participant R as Recorder
  participant O as Operator
  C->>T: initialize exporter and start health or request span
  opt metered operation
    C->>B: admit budget and record measured usage
  end
  C->>R: emit bounded outcomes and decisions
  R->>T: update counters, histograms and objective inputs
  opt diagnostics requested
    O->>R: export bundle or bounded daemon ring
    O->>T: inspect latency, freshness, cost and SLO reports
  end
```

#### Replay recorded calls and compare results

```mermaid
sequenceDiagram
  participant O as Operator or evaluator
  participant B as Recorded bundle
  participant R as Replay harness
  participant C as Current CeRAG build
  O->>R: replay tools, retrieval or model cassette
  R->>B: load recorded inputs, responses and baseline metadata
  loop replayable call sequence
    R->>C: run scoped tool against chosen build and snapshot
    C-->>R: current response
    R->>R: compare result, rank, content or route
  end
  R-->>O: divergence, missing cassette input, or matching report
```

#### Observability pseudocode

```text
observe_call(context, operation):
    span = enter_span(continue_valid_trace(context))
    recorder = select_recording_mode(context)
    outcome = execute_with_stage_measurements(operation)
    emit_redacted_events(span, outcome.metrics)
    if allowed(recorder): append_bounded_decisions_and_outcome(recorder, outcome)
    return outcome

replay(bundle, current, scope):
    for call in replayable_inputs(bundle):
        compare(normalize(current.call(call, scope)), bundle.expected(call))
    return replay_report()
```

Source: [`init.rs`](../../crates/cerag-telemetry/src/init.rs), [`recorder.rs`](../../crates/cerag-telemetry/src/recorder.rs), [`metrics.rs`](../../crates/cerag-telemetry/src/metrics.rs), [`cost.rs`](../../crates/cerag-telemetry/src/cost.rs), [`slo.rs`](../../crates/cerag-telemetry/src/slo.rs), [`debug_cmd.rs`](../../crates/cerag-cli/src/debug_cmd.rs), [`observe_cmd.rs`](../../crates/cerag-cli/src/observe_cmd.rs).

## 8.3 Client integration, task evaluation and regression evidence

The Python and TypeScript SDKs use the local Code Mode broker. The evaluation package mines or loads task fixtures, pins workspaces, runs profiles and model or CLI adapters, grades outcomes, then estimates differences and costs. Offline cassette replay, public corpora, shadow runs and support calibration exercise different evaluation surfaces. `cerag-testkit` shares golden, determinism and secret-fixture checks across Rust tests.

### Evaluation and SDK subcomponents

```mermaid
flowchart LR
  S["SDK bindings and Code Mode broker"]
  T["Task schema, public corpora, mining and seeded fixtures"]
  W["Pinned workspace and environment"]
  H["Profiles, harnesses, model and CLI adapters"]
  G["Citation and outcome graders"]
  R["Report, statistics, failure attribution and release gates"]
  V["Shared testkit, fuzz and regression fixtures"]
  S -->|"agent tool access"| H
  T -->|"task and fixture identities"| W
  W -->|"isolated base inputs"| H
  H -->|"answers, tool traces, costs and patches"| G
  G -->|"quality, paired comparisons and validity flags"| R
  V -->|"deterministic regression evidence"| R
```

### Execute a benchmark and assign a gate verdict

```mermaid
flowchart TD
  A["Load validated task set and choose matched profiles and seeds"]
  B["Prepare pinned isolated workspace"]
  C["Run selected harness with sample and spend constraints"]
  D["Grade task class, record costs and retain redacted evidence"]
  E{"Review output validity and coverage?"}
  F["Report inconclusive or invalid cases"]
  G["Compute paired comparisons and controlled gate outcome"]
  A -->|"task"| B
  B -->|"profile inputs"| C
  C -->|"trace and outcome"| D
  D -->|"evaluated evidence"| E
  E -->|"insufficient evidence"| F
  E -->|"usable comparison"| G
```

#### Evaluation run and comparative report

```mermaid
sequenceDiagram
  participant O as Evaluator
  participant T as Task set
  participant W as Workspace manager
  participant H as Harness and adapters
  participant G as Graders and reports
  O->>T: select tasks, profiles and seeds
  loop matched task run
    T->>W: prepare base-only workspace and environment
    W->>H: start selected tool or model adapter
    H->>H: execute bounded turns and record tool access and costs
    H->>G: submit evidence and candidate answer or patch
    G->>G: grade by task class and attribute failures
  end
  G-->>O: report metrics, intervals, budget and release decision
```

#### SDK and deterministic fixture validation

```mermaid
sequenceDiagram
  participant A as Integration or test
  participant S as Python or TypeScript binding
  participant B as Code Mode broker
  participant T as Tool API
  participant K as Assertion
  A->>S: call generated binding in configured local integration
  S->>B: send tool and typed arguments
  B->>T: apply broker scope and forward call
  T-->>S: structured operation result
  S->>K: verify expected schema, evidence or golden output
  K-->>A: pass or classified discrepancy
```

#### Evaluation pseudocode

```text
evaluate(tasks, profiles, harnesses, seeds):
    runs = []
    for case in matched_combinations(tasks, profiles, harnesses, seeds):
        workspace = checkout_only_pinned_base(case.task)
        result = drive_harness(workspace, case, bounded_budget)
        record_trace_usage_and_cassette_if_enabled(result)
        runs.add(grade(result, case.task.rubric_or_test_criteria))
    return paired_report_and_gate(runs, detect_invalid_or_shortcut_runs(runs))
```

Source: [`cerag_codemode.py`](../../sdk/py/cerag_codemode.py), [`cerag_codemode.ts`](../../sdk/ts/cerag_codemode.ts), [`runner.py`](../../eval/src/cerag_eval/runner.py), [`workspace.py`](../../eval/src/cerag_eval/workspace.py), [`harness.py`](../../eval/src/cerag_eval/harness.py), [`grading.py`](../../eval/src/cerag_eval/grading.py), [`gate.py`](../../eval/src/cerag_eval/gate.py), [`lib.rs`](../../crates/cerag-testkit/src/lib.rs).

## 8.4 Delivery, administrative jobs and deployment verification

Repository automation defines local checks, source and container verification, nightly Rust fuzzing, reproducible release matrices and installation smoke tests. Helm and Compose assemble hosted dependencies. Operator jobs probe rollout, freshness, recovery, migrations and data disposition.

### Delivery and operations subcomponents

```mermaid
flowchart LR
  C["Makefile, local CI scripts and hosted workflows"]
  T["Rust, Python, dependency and live-service tests"]
  R["Build and sign release bundles"]
  I["Installer and signed updater"]
  D["Helm, Compose and storage migration or GC jobs"]
  O["Operations drills, admin controls and readiness records"]
  C -->|"run checks on source revision"| T
  T -->|"release workflow evidence"| R
  R -->|"binary, signatures and supply chain metadata"| I
  D -->|"deployed system and database"| O
  O -->|"operational checks and retained reports"| T
```

### Validate and operate a distribution

```mermaid
flowchart TD
  A["Select revision and target release platform"]
  B["Run language, dependency, storage and reproducibility checks as configured"]
  C{"Checks and release configuration accepted?"}
  D["Report failing check or unavailable environment"]
  E["Build package, sign and verify distribution metadata"]
  F["Install or update locally, or deploy configured hosted services"]
  G["Run migration, health and recovery checks"]
  A -->|"source revision"| B
  B -->|"check status"| C
  C -->|"no"| D
  C -->|"yes on release path"| E
  E -->|"selected deployment"| F
  F -->|"verified operational state"| G
```

#### Release, installation and hosted health

```mermaid
sequenceDiagram
  participant C as CI or local check runner
  participant R as Release workflow
  participant I as Installer or updater
  participant H as Helm and operator jobs
  participant S as Hosted storage and services
  C->>R: provide build and quality inputs on release trigger
  R->>R: package platform artifacts and sign release metadata
  I->>R: retrieve selected published artifacts
  I->>I: validate required signatures and perform atomic update
  opt hosted deployment
    H->>S: migrate catalogue and start configured deployments
    H->>S: run liveness, GC and operational probes
    S-->>H: health, readiness or failure evidence
  end
```

#### Delivery pseudocode

```text
check_revision(revision):
    run_format_lint_test_dependency_and_reproducibility_checks(revision)
    if live_services_configured: run_storage_and_pipeline_integration()

deliver_release(revision, platform):
    artifacts = build_platform_bundle(revision, platform)
    sign_and_publish_per_release_workflow(artifacts)
    installer.verify_before_selecting_release(artifacts)

operate_hosted(environment):
    migrate_catalogue_before_serving(environment)
    start_enabled_pipeline_and_query_roles(environment)
    observe_health_freshness_and_retention(environment)
```

Source: [`Makefile`](../../Makefile), [`ci.yml`](../../.github/workflows/ci.yml), [`fuzz.yml`](../../.github/workflows/fuzz.yml), [`release.yml`](../../.github/workflows/release.yml), [`ci-local.sh`](../../scripts/ci-local.sh), [`install.sh`](../../scripts/install.sh), [`migrate-job.yaml`](../../deploy/helm/cerag/templates/migrate-job.yaml), [`gc-cronjob.yaml`](../../deploy/helm/cerag/templates/gc-cronjob.yaml), [`compose.yaml`](../../deploy/compose/compose.yaml).
