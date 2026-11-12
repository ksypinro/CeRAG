# CERAG engineering contract

| Field | Value |
|---|---|
| Version | 1.0 — awaiting sign-off |
| Implements | `requirement.md` Section 7 (CON-001 to CON-075) |
| Machine-readable parts | `crates/cerag-core/src/budget.rs`, `crates/cerag-core/src/config.rs`, `docs/schema/cerag-config.schema.json` |
| Changed by | A pull request reviewed by the tech lead and the security owner. Updated at every stage gate. |

This contract says what CERAG promises, to whom, within which limits, and how each promise is checked. Where the contract and the code disagree, the code's tests are wrong until the contract is changed.

## Sign-off

| Role | Name | Date | Decision |
|---|---|---|---|
| Engineering owner | | | |
| Security owner | | | |
| Product owner | | | |

## 1. Task classes

Every request is assigned exactly one class, by the caller or by the router (CON-001). Only T6 writes, and only inside an execution-plane workspace (CON-002).

| Class | Name | Input | Output | Accepted when |
|---|---|---|---|---|
| T1 | Search and navigation | Query, optional scope | Ranked locations with citations | The gold location is in the top k |
| T2 | Explanation | Question, optional scope | Prose where every repository claim has a citation | All citations validate and a calibrated rubric judges it correct |
| T3 | Impact analysis | Symbol, file or diff | Affected symbols, files, tests, owners and services, each with a precision tier | Precision and recall against the gold affected set meet the gate |
| T4 | Review | Diff or pull request | Findings with severity, location, evidence and a suggested fix | Precision and recall on seeded defects and historical reviews meet the gate |
| T5 | Debugging | Failing test, log, stack trace or issue | Root-cause location, evidence chain, reproduction | The gold root cause is localised; the failure reproduces in the sandbox where feasible |
| T6 | Code change | Task description, optional issue | Diff, verification report, uncertainty statement | All verification gates pass and a person with write permission approves |

Each class has a named owner, a golden evaluation set (BP-04), and a budget row (Section 3) (CON-003).

| Class | Owner (role) |
|---|---|
| T1, T2 | Retrieval engineer |
| T3 | Indexing lead |
| T4, T6 | Agent and verification lead |
| T5 | Evaluation lead |

## 2. Scope of an answer

- **Explicit scope.** Every request resolves, before retrieval, to a tenant, a set of repositories, and for each repository exactly one commit or one overlay on one commit. A branch name is resolved to a commit once and the commit is reported in every result (CON-010).
- **Default scope.** The caller's current repository at `HEAD`, with the working-tree overlay in local mode, or the default-branch head in server mode (CON-011).
- **One snapshot.** A response never mixes two commits of the same repository unless the request is comparative (history, blame, diff). Comparative results label each item with its commit (CON-012).
- **No silent widening.** Multi-repository scope is explicit or derived from declared dependencies (CON-013).
- **Indexed branches.** Default branch always; protected branches by default; open pull-request heads as overlays; other branches on demand (CON-014). Configured under `scope.branches`.

## 3. Budgets

Budgets are enforced by the control plane, not by the agent (CON-020). When a budget runs out, the system stops, returns what it has, and says which budget was hit; it never truncates silently (CON-021). Repositories may lower or raise budgets between the default and the maximum below (CON-022). Cost is attributed per request (CON-023, implemented in BP-05 and BP-27).

| Class | Latency target | Tool calls (default / max) | Retrieved tokens (default / max) | Wall clock max |
|---|---|---|---|---|
| T1 | 1 s per tool call at p95 | 3 / 10 | 2,000 / 8,000 per call | 30 s |
| T2 | first grounded answer within 30 s | 10 / 25 | 16,000 / 48,000 per task | 3 min |
| T3 | 60 s | 15 / 40 | 24,000 / 64,000 per task | 5 min |
| T4 | 3 min for a diff of up to 500 changed lines | 25 / 60 | 32,000 / 96,000 per task | 10 min |
| T5 | 10 min | 40 / 100 | 48,000 / 128,000 per task | 30 min |
| T6 | asynchronous, progress at least every 30 s | 80 / 250 | rolling, at most 150,000 per model turn | 60 min |

Model-token and cost budgets have no default until BP-04 measures real usage. These numbers are planning targets and are recalibrated at the M1 gate (decision D15).

**Enforcement points.** The tool gateway enforces tool calls and retrieved tokens. The model gateway (BP-29) enforces model tokens and cost. The run orchestrator (BP-43) enforces wall-clock time.

### 3.1 Effective-context ceiling

Token budgets are sized against the context a model can use well, not its advertised window (CON-070). The initial ceiling for a model family is the smaller of half its advertised window and 120,000 tokens. The context-rot test (EVAL-078, BP-32) recalibrates each family.

| Model family | Advertised window | Initial ceiling | Last calibrated |
|---|---|---|---|
| Filled in as model families are qualified (BP-29) | | min(window / 2, 120,000) | not yet |

### 3.2 Cost per outcome

Every task class reports cost per successful task. A configuration is admissible only if it lies on the cost-quality frontier for at least one task class, or a written exception explains why it is kept (CON-071).

## 4. What runs where

No process that runs repository-controlled code has access to credentials, the host filesystem outside its workspace, the cloud metadata endpoint, or other tenants' data (CON-031).

| Activity | Plane | Network | Credentials |
|---|---|---|---|
| Reading and parsing repository bytes | Index | None required | Read-only repository token, held by the connector |
| Lexical, symbol and graph queries | Retrieval | None | None |
| Embedding and reranking | Retrieval, or an external provider under policy | Provider endpoint only, through the model gateway | Provider key, held by the control plane |
| Building, testing, any repository-defined command | Execution sandbox | Default deny; allowlisted registries through a proxy or mirror | None inside the sandbox |
| Precise indexers that invoke a build | Execution sandbox | As above | None |
| Opening a pull request | Control plane (proposer) | Code host only | Short-lived, repository-scoped token, never visible to the sandbox or a model |

## 5. Licensing

- **Indexed code (CON-040).** A licence expression is recorded per file and per package where detectable (BP-17) and is available in results on request.
- **Generated changes (CON-041).** New or upgraded dependencies and vendored or copied code are checked against the licence policy in `verification.gates.dependencies` (BP-39).
- **Model providers (CON-042).** Retention, training use and processing region are recorded in [`providers.md`](providers.md) before a provider is used. A repository may forbid external processing (`retrieval.semantic.external_processing: none`).
- **CERAG's own dependencies (CON-043).** Enforced by `deny.toml`. Analysers whose licences restrict use on private code are optional and off by default.

## 6. Acceptance

- No T6 output is done until verification passes and a person with write permission approves the pull request (CON-050).
- No T2 to T5 answer is returned as grounded unless it meets the grounding policy (CON-051, BP-20).
- Release gates use the metrics and thresholds in `requirement.md` Section 16 and the stage gates in `implementation-plan.md` Section 8.2 (CON-052).
- Every gating evaluation set has a recorded review of outcome validity and task validity (CON-073).

## 7. Autonomy levels

Each repository has a maximum autonomy level, configured as `change.autonomy`. The default is A0. No level merges without human review (CON-072).

| Level | Meaning | Human involvement |
|---|---|---|
| A0 | Answers only (T1 to T5) | None beyond asking |
| A1 | Proposes a plan and a diff in the developer's session | The developer applies changes |
| A2 | Edits in a sandboxed workspace and opens a draft pull request on request | Review before merge |
| A3 | Runs unattended from a ticket or chat message and opens a draft pull request | Review before merge; task types allow-listed |
| A4 | Runs a campaign across many repositories | Campaign owner approval, per-repository review, a halt rule |

## 8. Task horizon

Each configuration declares the task length, in estimated human working time, at which it succeeds 50% and 80% of the time on the private set. Tasks estimated beyond the 80% horizon are split or escalated before work starts (CON-074). Measured in BP-49 (EVAL-081).

## 9. Protocol

Tool contracts are versioned against an MCP revision. The target is 2026-07-28; the minimum supported is 2025-11-25 (CON-075, ADR 0010).

## 10. Threat model

The threat model is written in BP-03, reviewed by security engineering before Phase 1 implementation, and updated at every phase exit (CON-060).

## 11. Repository configuration

Each repository may carry a `.cerag.yaml` file. Its schema is `docs/schema/cerag-config.schema.json`, generated from the Rust types in `cerag-core::config`. Every key has a default and a description; unknown keys are errors. Check a repository with:

```bash
cerag config check [PATH]            # validate and summarise
cerag config check [PATH] --explain  # also list every file that would not be indexed as source, and why
cerag config schema                  # print the JSON Schema
```
