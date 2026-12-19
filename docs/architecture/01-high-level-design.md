# 1. High-level design

[Architecture index](README.md)

## 1.1 Purpose and stakeholders

CeRAG turns source repositories into commit-scoped, searchable evidence and exposes that evidence to coding agents. It can also manage a bounded source change from plan through verification and a human review decision. A developer can run it against a local Git checkout. A hosted operator can ingest from code hosts and serve authenticated requests against tenant-scoped indices. Evaluators replay tool or change runs and measure quality, cost, and regression risk.

| Stakeholder | Architecture concerns |
|---|---|
| Coding agent | Stable tool schemas, small and cited results, freshness and explicit degradation, scoped change actions |
| Repository maintainer | Git revision provenance, reproducible changes, scoped plans, test evidence, approval and publication status |
| Hosted operator | Tenant scope, access revocation, indexing lag, capacity, retention, restore, audits and rollout |
| Contributor or evaluator | Deterministic fixtures, transport parity, cross-language extraction, repeatable quality and cost measurements |

### System context

```mermaid
flowchart LR
  Dev["Developer or reviewer"] -->|"CLI and review decisions"| C["CeRAG"]
  Agent["Coding agent or integration"] -->|"MCP or local Code Mode client"| C
  Operator["Operator"] -->|"deploy, configure, inspect, recover"| C
  Git["Local Git repository"] -->|"commits and worktree changes"| C
  Host["GitHub or GitLab"] <-->|"webhooks, mirror fetch, issues, permissions, CI and review publication"| C
  CI["Build systems and CI"] <-->|"commands, status and evidence"| C
  Model["Optional local or remote model services"] <-->|"permitted model inputs and results"| C
  Observe["Telemetry and evaluation consumers"] <-->|"metrics, traces, run bundles and replay reports"| C
```

[CLI main](../../crates/cerag-cli/src/main.rs), [tool contract](../tools.md), [event pipeline](../pipeline.md), [managed runs](../run-orchestrator.md).

## 1.2 Logical component view

Each box is a responsibility boundary. Most boxes are libraries in the same Rust workspace. Process and storage boundaries are shown separately below. Arrows indicate the direction of a call, transfer, or state update.

```mermaid
flowchart TB
  subgraph Entrypoints["Entry points"]
    CLI["CLI command families"]
    MCP["MCP stdio or HTTP"]
    SDK["Code Mode SDK and local socket"]
    Host["Git host webhooks and reconciliation"]
    Client["Federation library or node client"]
    Ops["Operator jobs and evaluation"]
  end
  subgraph Runtime["Coordination"]
    Api["Operation API and profile"]
    Daemon["Local daemon, watch and index child"]
    Pipeline["Hosted gateway, bus and ingest workers"]
    Fleet["Hosted query nodes and routing"]
    Auth["Identity, ACL, path scope and quotas"]
    Run["Managed changes and background scheduler"]
  end
  subgraph Compute["Index and query"]
    Read["Read tools and snapshot engine"]
    Intake["Git input and classification"]
    Parse["Parsing, facts and chunks"]
    Graph["Projects, graph, history and evidence layers"]
    Search["Lexical, symbol, regex and optional dense retrieval"]
    Pack["Context fitting, citation and rendering"]
    Models["Model gateway and adapters"]
  end
  subgraph Change["Changes and verification"]
    Policy["Policy and workspace capability checks"]
    Write["Write session and sandbox"]
    Build["Build environment recipes and evidence"]
    Verify["Independent verification and review"]
  end
  subgraph State["State"]
    Catalog["Catalogue and ref or overlay metadata"]
    CAS["Immutable segment objects"]
    Records["Run records, audit and telemetry"]
  end
  CLI --> Api
  CLI --> Daemon
  CLI --> Run
  MCP --> Api
  MCP --> Auth
  Client --> Fleet
  SDK --> Api
  Host --> Pipeline
  Ops --> Pipeline
  Ops --> Fleet
  Ops --> Run
  Api --> Read
  Daemon --> Api
  Daemon --> Intake
  Pipeline --> Intake
  Fleet --> Auth
  Fleet --> Search
  Fleet --> Catalog
  Fleet --> CAS
  Auth --> Catalog
  Intake --> Parse
  Parse --> Graph
  Parse --> Search
  Parse --> CAS
  Graph --> CAS
  Search --> CAS
  Intake --> Catalog
  Read --> Catalog
  Read --> CAS
  Read --> Search
  Read --> Graph
  Read --> Pack
  Search --> Models
  Pack -->|"fitted evidence"| Read
  Run --> Policy
  Run --> Write
  Run --> Read
  Write --> Build
  Run --> Verify
  Verify --> Build
  Run --> Records
  Fleet --> Records
  Pipeline --> Records
```

| Boundary | Main crate ownership |
|---|---|
| Entry points and local runtime | `cerag-cli`, `cerag-api`, `cerag-mcp`, `cerag-daemon` |
| Repository intake and immutable state | `cerag-git`, `cerag-classify`, `cerag-parse`, `cerag-facts`, `cerag-chunk`, `cerag-cas`, `cerag-catalog` |
| Code intelligence | `cerag-projects`, `cerag-link`, `cerag-history`, `cerag-derived` and catalogue evidence layers |
| Retrieval and context | `cerag-tools`, `cerag-lexical`, `cerag-retrieve`, `cerag-context`, `cerag-vector`, `cerag-models` |
| Hosted services and identities | `cerag-server`, `cerag-connectors`, `cerag-authz` |
| Change control and execution | `cerag-agent`, `cerag-write`, `cerag-policy`, `cerag-sandbox`, `cerag-buildenv`, `cerag-verify` |
| Shared contracts, evidence and tests | `cerag-core`, `cerag-telemetry`, `cerag-testkit`, evaluation and deployment directories |

The complete manifest-derived dependency graph is in the [implementation coverage](09-implementation-coverage.md).

## 1.3 Main runtime interactions

### Publish or refresh an index

```mermaid
flowchart LR
  Local["Local index or daemon queue"] --> Target["Resolve repository and target commit"]
  Remote["Webhook or periodic reconciliation"] --> Queue["Normalize event, route and coalesce"]
  Queue --> Mirror["Update tenant mirror"]
  Mirror --> Target
  Target --> Scan["Enumerate eligible paths, classify and scan"]
  Scan --> Fact["Reuse or derive facts and chunks"]
  Fact --> Layers["Build lexical shards, graph and manifest"]
  Layers --> Flush["Flush immutable segments"]
  Flush --> Publish{"Catalogue ref version still matches?"}
  Publish -->|Yes| Serve["Publish generation and move ref atomically"]
  Publish -->|No| Conflict["Keep current ref and report conflict"]
  Serve --> Enrich["Optional later evidence layers"]
  Worktree["Working-tree edits"] --> Overlay["Build scoped overlay against a base"]
  Overlay --> ServeOverlay["Serve base plus applicable overlay"]
```

Local and hosted intake share the ingestion and storage abstractions. The hosted pipeline also refreshes permissions, records watermarks, separates priorities, and keeps lexical availability distinct from enrichment. Worktree paths and presented evidence are evaluated against the appropriate view. [catalogue ingest](../../crates/cerag-catalog/src/ingest.rs), [overlay](../../crates/cerag-catalog/src/overlay.rs), [server pipeline](../../crates/cerag-server/src/pipeline.rs).

### Answer an agent request

```mermaid
flowchart LR
  Client["CLI, MCP or Code Mode client"] --> Gate{"Supported operation and authorized scope?"}
  Gate -->|No| Err["Typed permission, schema or transport error"]
  Gate -->|Yes| Pin["Select and scope base, ref or overlay"]
  Pin --> Route{"Tool and query type"}
  Route -->|Search| Search["Select retrieval lanes and rank"]
  Route -->|Navigate| Nav["Read manifest, graph, history or CI and issue metadata"]
  Route -->|Context| Ctx["Select and fit cited evidence"]
  Route -->|Diagnostics| Status["Return status, validation or explanation"]
  Search --> Reply["Envelope with citations, freshness and budgets"]
  Nav --> Reply
  Ctx --> Reply
  Status --> Reply
  Reply --> Client
```

The authenticated MCP path applies repository and audience constraints to data selection and response shaping. Fleet node queries independently check repository scope and shard ownership. The local request path can use a daemon proxy or an in-process engine. Optional models and graph layers have explicit fallback or missing-evidence paths. [operation API](../../crates/cerag-api/src/lib.rs), [tool dispatch](../../crates/cerag-tools/src/tools/mod.rs), [hosted query node](../../crates/cerag-server/src/fleet/node.rs).

### Manage a repository change

```mermaid
flowchart LR
  Intake["Change request and pinned base"] --> Plan["Plan, scope and approval checks"]
  Plan --> Work["Prepare private workspace and checkpoint"]
  Work --> Edit["Apply bounded changes through write tools"]
  Edit --> Check["Preliminary checks and independent verification"]
  Check -->|Repair allowed| Edit
  Check -->|Evidence accepted| Verified["Prepare proposal and attestation"]
  Check -->|Blocked or limit reached| Stop["Record stopped, paused or failed state"]
  Verified --> Gate{"Publication applicable and permitted?"}
  Gate -->|Yes| Proposal["Control plane publishes a draft"]
  Gate -->|Local review| Review["Authorized human review"]
  Gate -->|Blocked| Stop
  Verified -->|Managed CI configured| CI["Bind CI round to proposal and candidate"]
  Proposal --> Review
  CI -->|Passed| Review
  CI -->|Repair allowed| Edit
  CI -->|Terminal failure| Stop
  Review -->|Approve, reject or revise| Outcome["Record decision or reopen editing"]
  Review -->|Host landing permitted| Land["Queue and confirm landing where configured"]
```

Separate CLI paths handle standalone write sessions, managed runs, and host proposal operations. Plan and check evidence bind to the base and candidate. Edits and accepted rebases invalidate stale evidence. Operator actions and publication decisions use their own policy checks. [run controller](../../crates/cerag-agent/src/run.rs), [managed CLI](../../crates/cerag-cli/src/run_cmd.rs), [proposal CLI](../../crates/cerag-cli/src/propose_cmd.rs).

## 1.4 Deployment and process view

```mermaid
flowchart TB
  subgraph Workstation["Developer workstation"]
    Front["cerag CLI, stdio MCP or Code Mode"]
    D["Per-user daemon"]
    I["Lower-priority index child"]
    PW["Isolated parser worker"]
    LS["Local sandbox backend"]
    Repo["Git checkout and private worktrees"]
    Index["SQLite catalogue and disk segments"]
    Run["Private run and replay records"]
    Front -->|"local IPC when selected"| D
    D -->|"supervises"| I
    I --> PW
    I --> Repo
    I --> Index
    Front -->|"direct engine when selected"| Index
    D --> Index
    Front --> LS
    LS --> Repo
    Front --> Run
  end
  subgraph Hosted["Per-tenant hosted configuration"]
    GW["Pipeline deployment and webhook listener"]
    Node["Query-node StatefulSet and service"]
    Fc["Federation caller or node client"]
    Jobs["Migration hook, GC CronJob and operator jobs"]
    NATS["NATS JetStream or in-memory bus"]
    PG["Postgres catalogue, permissions, audit and optional pgvector"]
    S3["S3-compatible tenant segment store"]
    Mirrors["Repository mirrors and node cache"]
    TEI["Optional self-hosted embedding endpoint"]
    GW --> NATS
    GW --> PG
    GW --> S3
    GW --> Mirrors
    Fc --> Node
    Node --> PG
    Node --> S3
    Node --> Mirrors
    GW --> TEI
    Jobs --> PG
    Jobs --> S3
  end
  subgraph MCPHTTP["Separate MCP HTTP process"]
    Http["cerag mcp --http"]
    LocalIdx["Configured Git roots and local index"]
    Http --> LocalIdx
  end
  Http -->|"configured auth and audit"| PG
```

| Deployment path | Implementation |
|---|---|
| Local | The `cerag` process dispatches in-process commands and worker subcommands. Daemon IPC uses platform-specific local transport. The SQLite catalogue, segment files and run state resolve under the configured CeRAG home. |
| Hosted | Helm templates define an optional pipeline Deployment, query-node StatefulSet and Service, catalogue migration Job, garbage collection CronJob, and optional embedding Deployment and NetworkPolicy. A separate local Compose setup provisions development Postgres and MinIO. |
| HTTP | The current MCP HTTP command builds an in-process engine over configured Git roots and the local index. When configured, it uses the tenant catalogue for authorization and audit. The fleet node and hybrid service have separate entry points. TLS and upstream transport settings depend on deployment. |
| Build isolation | Sandbox execution uses platform-selected local drivers or the configured container driver. The microVM module supplies Firecracker configuration and guest-agent building blocks. Recipe discovery, dependency snapshots, runtime resource controls, and verification reports sit above those backends. |

[daemon](../daemon.md), [server storage](../server-storage.md), [Helm templates](../../deploy/helm/cerag/templates), [Compose](../../deploy/compose/compose.yaml), [server sandbox](../server-sandbox.md).

## 1.5 Data and consistency view

| Record or identifier | System of record and invariants |
|---|---|
| Repository, commit and ref | Git supplies immutable object identity. Catalogue observations and ref histories record what was seen and what generation was selected. |
| Segment and manifest | CAS stores typed, validated immutable objects. Directory keys and segment keys support structural sharing and reuse. Files retain path classification and references to their derived segments. |
| Generation | An immutable record describes repository, commit, manifest and available layers. Ref movement is version-checked and transactional. Consumers pin a snapshot or select an eligible overlay. |
| Overlay | A named, repository-scoped delta shares its base generation and tracks working-tree content or another target snapshot. Compatibility checks determine whether it can be applied. |
| Citation | A path and line span tied to a commit or working-tree identity. A result’s citation and policy scope must correspond to the view that produced it. |
| Access and policy state | Hosted identity, mirrored access, network and path controls, audits, and scoped workspaces mediate reads, writes and publication. |
| Candidate and evidence | Base, patch digest, checks, verification report and any attestation or CI event bind to a candidate. A managed run records transitions, checkpoints, limits, and artifacts. |
| Telemetry and evaluation | Structured metrics, traces, replay bundles and evaluation records track scenario, provenance and cost. They are operational evidence with their own retention boundaries. |

### Main records and references

```mermaid
erDiagram
  REPOSITORY ||--o{ REF : has
  REPOSITORY ||--o{ GENERATION : derives
  REF }o--|| GENERATION : selects
  REF ||--o{ REF_MOVE : records
  GENERATION }o--|| MANIFEST : roots
  GENERATION ||--o{ LAYER : declares
  MANIFEST ||--o{ FILE_RECORD : reaches
  FILE_RECORD }o--o{ SEGMENT : reuses
  LAYER }o--o{ SEGMENT : references
  OVERLAY }o--|| GENERATION : bases_on
  RUN ||--o{ CANDIDATE : records
  CANDIDATE ||--o{ EVIDENCE : binds
  CANDIDATE ||--o{ CI_RESERVATION : correlates
```

The diagram describes logical references. Local and hosted backends can encode them in database rows, embedded records, or indirect object references. Overlay records are a generation kind, represented separately here to show the base relationship.

### Failure and recovery boundaries

| Condition | Existing behavior |
|---|---|
| Indexing stops before ref publication | Last published generation remains reachable. GC can collect unreferenced objects after its grace interval. |
| Ref version changes during publication | Version check rejects the stale move. Repository history and observed commit stay distinguishable. |
| Parser or optional layer fails | Applicable rows carry warnings or degraded evidence. Parsed, inferred, runtime and precise evidence have distinct provenance. |
| Hosted identity or scope is invalid | Request is rejected or relevant results are omitted according to the operation contract. Authorization is checked against current scope for subsequent accesses. |
| Model budget or provider unavailable | Optional stages can degrade, return structured warnings, or use configured fallback. Host and model settings determine availability. |
| Change run is interrupted or candidate becomes stale | Journal, checkpoints, and budget accounting support recovery. Candidate-bound checks repeat after an edit or accepted rebase. |
| Hosted operator needs restore or rollback | Rollback moves refs. Backups and restore require the matching catalogue and segment objects. Migration can build new extractor generations side by side. |

## 1.6 Architecture decisions and constraints

| Decision | Consequence |
|---|---|
| Rust workspace and shared tool schema | CLI, MCP and daemon can share one operation contract. Parser and sandbox worker entry points can run with separate process lifecycles. |
| Git object access and snapshot identifiers | Tool results can point to precise source revisions. Worktree views require explicit overlay identity. |
| Immutable segments and a versioned ref pointer | Reuse, rollback and concurrent publication have distinct boundaries. Readers resolve metadata before loading physical objects. |
| Tree-sitter facts plus link and evidence layers | Cross-language indexing supports useful baseline navigation with different levels of precision. Source facts, external indexes, and runtime or inferred evidence keep their origin. |
| Policy checks and independent verification | Repository content, model output, sandbox output and CI observations enter through controlled interfaces. Evidence and decisions can be audited against a candidate. |
| Offline local defaults and separately configured hosted services | Basic local navigation does not require a model provider. Network services add authorization, lifecycle and deployment obligations. |

See [ADRs](../adr/README.md), [operational behavior](../operations.md), and [release readiness](../ga-readiness.md).
