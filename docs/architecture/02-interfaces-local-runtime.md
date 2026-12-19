# 2. Low-level design · Interfaces and local runtime

The CLI is the composition root. In-process CLI operations, MCP and the local daemon share the read operation contract. Managed writes and hosted authorization extend it at their respective boundaries.

[Architecture index](README.md)

## 2.1 CLI composition and command dispatch

`cerag-cli` selects command families, validates flags, opens the selected repository and storage, and presents machine-readable or human-readable results. Worker modes enter early so initialization cannot interfere with their process protocols.

| Command family | Handler or boundary |
|---|---|
| `index`, generations, rollback, GC, catalogue operations | `index_cmd`, with optional embedding and precise evidence |
| Search, navigation, CI and issue tools, context | `tools_cmd` and the operation API. `ci_cmd` (`cerag ci`) and `issues_cmd` (`cerag issues sync`) ingest local CI jobs and code-host issues into the local index. |
| Graph inspection, live and precise navigation, runtime and inference | `graph_cmd`, `live_graph`, `precise_cmd`, `runtime_cmd`, `infer_cmd` |
| MCP, Code Mode, watches, worktree snapshots and updates | `tools_cmd`, `codemode_cmd`, `worktree_cmd`, `daemon_cmd` |
| Server, fleet, hybrid, admin, observation and costs | `server_cmd`, `fleet_cmd`, `hybrid_cmd`, `admin_cmd`, `observe_cmd` |
| Managed and standalone changes, verification, sandbox and build | `run_cmd`, `write_cmd`, `propose_cmd`, `background_cmd`, `verify_cmd` with `verify_attest` and `verify_judges`, `sandbox_cmd`, `buildenv_cmd`. Shared helpers: `policy_gate` (trusted request attributes, write switch and operator identity) and `registry_live` (package registries and OSV for the dependency gate). |
| Configuration, diagnostics, models, replay and evaluation | `config_cmd`, `doctor_cmd`, `debug_cmd`, `models_cmd`, `rank_cmd`, `eval_cmd`, `shadow_cmd`, `notes_cmd`, `explain_cmd`, `chunk_cmd`, `derived_cmd` |

### CLI subcomponents

```mermaid
flowchart LR
  M["main"]
  W["Parser worker, sandbox launcher and index child"]
  D["Command matcher"]
  R["Read tool CLI and MCP setup"]
  A["Admin and indexing command modules"]
  C["Write, run, proposal and background modules"]
  X["Diagnostics, configuration and evaluation modules"]
  M -->|"early lifecycle entry"| W
  M -->|"initialize telemetry and dispatch"| D
  D -->|"read and transport commands"| R
  D -->|"index or operate deployment"| A
  D -->|"change or verify"| C
  D -->|"observe or evaluate"| X
```

### Route a request to a process and operation

```mermaid
flowchart TD
  A["Parse arguments"]
  B{"Worker-only invocation?"}
  C["Enter worker protocol immediately"]
  D["Initialize telemetry and select handler"]
  E{"Normal read or stdio MCP?"}
  F["Resolve repository and profile"]
  G{"Compatible daemon allowed and available?"}
  H["Execute through RemoteApi"]
  I["Execute local API"]
  J["Delegate to matched command module"]
  K["Render result and return exit status"]
  A -->|"argv"| B
  B -->|"yes"| C
  B -->|"no"| D
  D -->|"known command"| E
  E -->|"yes"| F
  E -->|"other family"| J
  F -->|"local configuration"| G
  G -->|"yes"| H
  G -->|"no"| I
  H -->|"tool response"| K
  I -->|"tool response"| K
  J -->|"command outcome"| K
```

#### CLI tool call and MCP startup

```mermaid
sequenceDiagram
  participant U as User or agent
  participant C as tools_cmd
  participant D as Daemon client
  participant L as Local API
  participant M as MCP runtime
  U->>C: read command or stdio MCP options
  C->>C: parse arguments, repo and tool profile
  alt MCP daemon mode enabled
    C->>D: ensure daemon build and request watch
  else CLI daemon mode enabled
    C->>D: discover and reuse compatible daemon
  end
  alt remote API available
    D-->>C: RemoteApi instance
  else direct or fallback
    C->>L: construct local Engine and Api
  end
  alt interactive tool via MCP
    C->>M: serve_stdio with chosen implementation
  else standalone CLI tool
    C-->>U: JSON or text and numeric status
  end
```

#### Code Mode generation and execution

```mermaid
sequenceDiagram
  participant C as codemode_cmd
  participant S as Py or TS helpers
  participant B as Local broker
  participant A as Operation API
  C->>S: generate bindings from the pinned tool definition set
  S->>B: send framed tool request on private socket
  B->>B: parse request and check eligible tool
  alt admitted
    B->>A: call scoped operation
    A-->>B: structured response
  else invalid or unavailable
    B->>B: encode error
  end
  B-->>S: return JSON
```

#### CLI and broker pseudocode

```text
main(argv):
    if argv identifies internal worker: return worker_entry(argv)
    init_optional_telemetry()
    return command_match(argv).execute()

read_transport(options, mode):
    if daemon allowed and mode is stdio_mcp:
        remote = ensure_compatible_daemon_and_watch(options.repo)
    else if daemon allowed and mode is standalone:
        remote = find_running_compatible_daemon()
    return remote if available else open_local_api(options)

code_mode_handler(frame):
    request = validate_frame_and_tool(frame)
    if rejected: return structured_error
    result = api.call(request.tool, request.arguments)
    return error_record(result.structured) if result.is_error else ok_record(result.structured)
```

Source: [`main.rs · fn main(`](../../crates/cerag-cli/src/main.rs#L287), [`tools_cmd.rs · fn remote(`](../../crates/cerag-cli/src/tools_cmd.rs#L144), [`tools_cmd.rs · pub fn mcp(`](../../crates/cerag-cli/src/tools_cmd.rs#L581), [`codemode_cmd.rs · fn handle(`](../../crates/cerag-cli/src/codemode_cmd.rs#L79).

## 2.2 Operation API and MCP

`Operations` separates tool schemas and execution from transport. `Api` supplies a profile and an `Arc<Engine>`. Transport-specific code turns the same result into text, CLI exit status, or MCP content and resource links. When hosted authentication is configured, MCP propagates a caller-derived context to tool execution.

### API and MCP subcomponents

```mermaid
flowchart LR
  S["Stdio service and discovery"]
  H["Stateless HTTP MCP router"]
  X["HTTP authentication middleware"]
  A["Operations and shared Api"]
  E["Tool Engine"]
  R["Envelope, text and citation links"]
  W["Optional write API"]
  S -->|"tool list and call"| A
  H -->|"HTTP admission"| X
  X -->|"scoped caller context"| A
  A -->|"validated profiled execution"| E
  E -->|"result or typed error"| R
  W -->|"delegate read operations"| A
```

### Dispatch and encode a transport call

```mermaid
flowchart TD
  A{"Discover, list or call?"}
  B["Return protocol metadata or pinned definitions"]
  C["Create call context and continue trace"]
  D["Execute the profiled operation"]
  E{"Operation error?"}
  F["Encode typed error and status"]
  G["Render structured result, text and citation links"]
  A -->|"discovery or list"| B
  A -->|"tool call"| C
  C -->|"profile and context"| D
  D -->|"outcome"| E
  E -->|"yes"| F
  E -->|"no"| G
```

#### MCP discovery, tool call and result mapping

```mermaid
sequenceDiagram
  participant C as MCP client
  participant M as rmcp handler
  participant A as Operations
  participant E as Tool dispatch
  C->>M: discover or initialize and list tools
  M->>A: definitions for active profile
  M-->>C: versions, manifest metadata and tool schemas
  C->>M: tools call with arguments and trace metadata
  M->>A: call name, args and context
  A->>E: validate and dispatch
  E-->>A: envelope or error
  A-->>M: Response with structure, text and citations
  M-->>C: MCP result with resource links or tool error
```

#### HTTP request admission

```mermaid
sequenceDiagram
  participant C as HTTP client
  participant H as Router
  participant X as HttpAuth
  participant O as Scope and audit
  participant A as MCP operation
  C->>H: HTTP request to MCP endpoint
  H->>H: check allowed host and origin
  opt authentication configured
    H->>X: authenticate request
    X->>O: resolve current caller and repository scope
    alt refused
      X-->>C: status and authentication metadata
    else admitted
      X->>H: attach scoped Caller
    end
  end
  opt request admitted
    H->>A: call with scoped CallContext
    A->>O: audit authorized call when configured
    A-->>C: structured MCP response
  end
```

#### Operation calling pseudocode

```text
call(name, inputs, caller_context, traceparent):
    start_execute_tool_span_and_continue_valid_trace(traceparent)
    result = dispatch(engine, profile, name, inputs, caller_context)
    if result is error: return typed_error_response(result)
    return Response(
        structured = serialize(result),
        text = render(result),
        citations = result.item_citations,
        exit_code = 1 if result.is_empty else 0
    )

mcp_call(request):
    context = scoped_http_caller_or_local_context(request)
    return mcp_format(api.call(request.name, request.args, context, traceparent))
```

Source: [`lib.rs · pub trait Operations`](../../crates/cerag-api/src/lib.rs#L19), [`lib.rs · pub fn call(`](../../crates/cerag-api/src/lib.rs#L68), [`lib.rs · async fn call_tool(`](../../crates/cerag-mcp/src/lib.rs#L162), [`lib.rs · pub async fn serve_http(`](../../crates/cerag-mcp/src/lib.rs#L233), [`auth.rs · pub async fn middleware(`](../../crates/cerag-mcp/src/auth.rs#L428).

## 2.3 Per-user daemon and worktree freshness

`cerag-daemon` binds a private local endpoint, multiplexes compatible clients onto per-repository engines, and supervises a lower-priority index child. It reuses the catalogue and local segments. The watch child resamples Git and working-tree state on relevant events, so the derived overlay depends on source state rather than the individual event payloads.

### Daemon subcomponents

```mermaid
flowchart LR
  C["Client, build handshake and RemoteApi"]
  T["Layout, lock and private transport"]
  Q["Protocol frames and connection handler"]
  E["Engine map and shared Api"]
  S["Supervisor and governance"]
  I["Index child, watch and overlay updater"]
  U["Signed update handler"]
  C -->|"connect or start"| T
  T -->|"admit local peer"| Q
  Q -->|"resolve and serve read request"| E
  Q -->|"update watched repositories or status"| S
  S -->|"spawn, send watch list and restart"| I
  I -->|"exit status and resource reporting"| S
  C -->|"explicit binary update"| U
```

### Dispatch a daemon frame and maintain the index child

```mermaid
flowchart TD
  A["Validate frame and command"]
  B{"Call, watch, status or shutdown?"}
  C["Open or reuse repository engine and register watch"]
  D["Invoke operation with selected profile"]
  E["Replace or start index child if needed"]
  F["Snapshot worktree on first run and debounced watch events"]
  G["Refresh overlay and enforce memory or battery policy"]
  H["Return administrative reply or stop daemon"]
  I{"Child exited?"}
  A -->|"framed request"| B
  B -->|"call"| C
  B -->|"watch registration"| E
  B -->|"admin command"| H
  C -->|"request context"| D
  C -->|"new repo"| E
  E -->|"watch list"| F
  F -->|"resample repository"| G
  G -->|"supervisor observes state"| I
  I -->|"restart after backoff"| E
  I -->|"continue watching"| F
```

#### Compatible client, API and asynchronous index maintenance

```mermaid
sequenceDiagram
  participant C as Local client
  participant D as Daemon server
  participant E as Shared engine
  participant W as Index child
  participant I as Catalogue and segments
  C->>D: hello
  D-->>C: build version and manifest hash
  C->>D: call with repository, profile and arguments
  D->>E: resolve and reuse or open engine
  opt newly watched repository
    D->>W: send repository registration
  end
  E->>I: select a published snapshot
  E-->>D: operation response
  D-->>C: framed reply
  loop initial scan and debounced events
    W->>I: create base when needed and refresh worktree overlay
  end
```

#### Resource governance and signed updates

```mermaid
sequenceDiagram
  participant D as Daemon supervisor
  participant W as Index child
  participant C as Update command
  participant S as Verified replacement
  W->>W: coalesce while on battery and check memory
  alt child exits
    W->>D: exit code
    D->>W: restart with backoff and resend watch list
  else normal operation
    D->>D: sample process usage, trim caches or exit after idle limit
  end
  C->>S: validate release signature, platform and version
  S->>S: probe candidate and replace executable on success
  S-->>C: report success or leave current binary serving
```

#### Local service pseudocode

```text
handle(request):
    match request:
        hello: return version_and_tool_manifest
        watch(repo): register(repo)
        call(repo, profile, op, args): register(repo); return shared_api(repo, profile).call(op, args)
        status: return daemon_and_child_state()
        debug_bundle: export_recent_recorder_ring()
        shutdown: stop_local_service()

supervise():
    until stopping:
        start_background_index_child()
        send_list_of_watched_repositories()
        wait_for_exit()
        if stopping: return
        retry_after_backoff()

on_worktree_update(repo):
    wait_if_required_by_battery_policy()
    ensure_index_base_and_refresh_overlay(repo)
    if indexer_over_memory_cap(): exit_for_restart()
```

Source: [`client.rs · pub fn ensure(`](../../crates/cerag-daemon/src/client.rs#L80), [`protocol.rs · pub enum Request`](../../crates/cerag-daemon/src/protocol.rs#L24), [`server.rs · fn handle(`](../../crates/cerag-daemon/src/server.rs#L421), [`server.rs · fn supervise(`](../../crates/cerag-daemon/src/server.rs#L156), [`indexer.rs · fn watch_repo(`](../../crates/cerag-daemon/src/indexer.rs#L83), [`transport.rs`](../../crates/cerag-daemon/src/transport.rs), [`update.rs`](../../crates/cerag-daemon/src/update.rs).
