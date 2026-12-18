# The local daemon (BP-12)

One `cerag` binary, one daemon per user, one shared index for every agent on the machine
([ADR 0016](adr/0016-local-daemon.md)).

Code: `crates/cerag-daemon` (`server`, `client`, `transport`, `indexer`, `governance`, `update`,
`protocol`, `paths`), `crates/cerag-cli/src/daemon_cmd.rs`, `crates/cerag-cli/src/doctor_cmd.rs`.

## Process model

```
agent A ── stdio ── cerag mcp ─┐
agent B ── stdio ── cerag mcp ─┼── Unix socket ── cerag daemon run ── engines (one per repository)
shell   ── cerag search ───────┘                        │
                                                        └── cerag daemon __indexer  (nice 10, background I/O)
                                                              watches repositories in use, keeps overlays current
```

- **`cerag mcp`** is a thin client. It starts the daemon if none runs, asks it to watch the repository,
  and forwards each tool call. Tool definitions come from the client's own pinned manifest; `hello`
  checks that the daemon is the same build (version and manifest hash), and a different build is
  stopped and replaced. `--no-daemon` or `CERAG_NO_DAEMON=1` serves from the client's own process, and
  so does a daemon that cannot start, with a note on standard error.
- **Read commands** (`cerag search`, `open`, …) use the daemon when one of this build is running and
  never start one. `--no-daemon` and `--worktree` run in process. Results are identical either way.
- **The daemon** keeps one engine per repository, shared by all clients and profiles, so decoded
  shards and open repositories are reused. It holds no per-client state.
- **The indexer** is a child process. For each repository in use it indexes `HEAD` if nothing is
  indexed, builds the working-tree overlay and keeps it current from file events (BP-10). It is
  restarted with back-off if it exits. Because queries and indexing are separate processes, indexing at
  low priority never slows an answer.

## Files

| Path | Contents |
|---|---|
| `$CERAG_HOME/index/` | Segment store and catalogue |
| `$CERAG_HOME/keys/cursor.key` | Cursor signing key, mode 0600 |
| `$CERAG_HOME/run/daemon.sock`, `daemon.lock` | Socket (0600) and single-instance lock, in a 0700 directory |
| `$CERAG_HOME/run/daemon.endpoint` | With the TCP transport (native Windows): address and token, owner-only |
| `$CERAG_HOME/logs/daemon.log` | Daemon and indexer log (no repository content) |

`$CERAG_HOME` defaults to `~/.cerag`. When the socket path would exceed the platform limit, the run
directory moves to a private `cerag-<uid>-<hash>` directory under the system temporary directory, with
the same owner and mode checks.

## Native Windows (NFR-071, BP-55)

On macOS and Linux, and on Windows under WSL 2, the daemon listens on a Unix socket. Native Windows
builds use loopback TCP with a token (`crates/cerag-daemon/src/transport.rs`):
- **Listening.** The daemon listens on `127.0.0.1` on a port the system picks.
- **The endpoint file.** It writes the address and a fresh 256-bit token to
  `$CERAG_HOME/run/daemon.endpoint`, replacing the file atomically.
- **Admission.** A client sends the token as its first line within 2 seconds. The daemon compares it
  in constant time, and closes a connection with a wrong or missing token without a reply. A
  connection from anywhere other than loopback is closed.
- **The access boundary** is the endpoint file. `$CERAG_HOME` defaults to `%LOCALAPPDATA%\cerag`,
  whose access control list admits only the user, SYSTEM and administrators. Another local user can
  reach the port but cannot read the token.

`CERAG_DAEMON_TRANSPORT=tcp` selects the same transport on macOS and Linux, which is how it is tested.

**Other platform differences:**
- **Detaching.** The daemon starts in a new process group with no console window.
- **Priority.** The indexer starts in the idle priority class.
- **Memory, CPU and battery** come from `tasklist` and `Win32_Battery`, as `ps` and `pmset` provide
  them on macOS. The daemon keeps the workspace's ban on unsafe code.
- **Updates.** `cerag update` renames the running binary to `cerag.old` before moving the new one in,
  because Windows cannot replace a running executable.

**Not compiled or run on Windows.** No Windows toolchain or machine was available, so only the shared
transport has been tested, on macOS.

## Protocol

One JSON object per line, at most 16 MiB: `hello`, `call`, `watch`, `status` and `shutdown`. A `call`
carries the repository root, catalogue name, profile, tool, arguments, model family and `traceparent`,
and returns the same response as an in-process call.

## Resource governance (NFR-004)

| Concern | Mechanism |
|---|---|
| Priority | The indexer sets nice 10 before starting threads. On macOS it also takes the background policy (`taskpolicy -b`): throttled disk I/O, efficiency cores. On Linux it takes the idle I/O class (`ionice -c 3`) when available; otherwise I/O priority follows nice. The daemon answers at normal priority. |
| Battery | On battery, each overlay updates at most every 10 seconds; events in between coalesce. |
| Memory | Cap 1.5 GB (`CERAG_DAEMON_MEMORY_MB`). Every 30 seconds the daemon checks its memory and drops its caches if over the cap. The indexer checks after each update, and if it is over the cap it exits so the daemon can restart it. |
| Idle | Both processes block on the socket and on file events; nothing polls. `CERAG_DAEMON_IDLE_EXIT_SECS` makes the daemon exit after a quiet period. |
| Offline | No network connections (NFR-035). |

## Commands

```
cerag daemon start | stop | status [--json] | run | service
cerag doctor [PATH] [--json]
cerag update BINARY [--sig FILE] [--allow-downgrade] [--to PATH]
```

`service` prints a launchd agent or systemd user unit. `run` exits successfully when a daemon of this
build is already running, so a service and on-demand starts do not conflict.

## Signed updates (SEC-044)

See [install.md](install.md#update). The release workflow builds the four platforms. It then signs
each binary with:
- minisign, with the trusted comment `cerag <version> <platform>`;
- Sigstore, keyless.

It also writes `SHA256SUMS`, an SBOM and the air-gapped bundle. `cerag update` checks:
1. the signature, against keys pinned in the binary;
2. the platform;
3. that the version is newer;
4. that the new binary runs and reports that version.

The replacement is an atomic rename, and the old binary is kept.

## Evidence

| Claim | Test |
|---|---|
| Two agents' `cerag mcp` share one daemon; it outlives them; a save becomes searchable without `cerag watch` | `crates/cerag-cli/tests/daemon.rs` `agents_share_one_daemon_and_unsaved_work_becomes_searchable` |
| Daemon results equal in-process results (search, outline, open, symbol) | `daemon_results_equal_in_process_results` |
| Idle CPU under 1% (daemon plus indexer, 10 s window) | `an_idle_daemon_uses_under_one_percent_cpu` |
| The TCP transport (native Windows) from the real binary: owner-only endpoint file, no socket, answers equal to in-process ones, connections with no token or a wrong one closed unanswered, endpoint removed on stop | `the_tcp_transport_serves_agents_and_refuses_connections_without_the_token`; token admission in `crates/cerag-daemon/src/transport.rs` |
| Indexer at nice ≥ 10, daemon at normal priority; restart over the memory cap | `the_indexer_runs_at_background_priority_and_restarts_over_the_memory_cap` |
| One daemon per home; run directory 0700, socket 0600; clean stop | `one_daemon_per_home_with_a_private_socket` |
| `doctor` reports and gives fixes; exit code 1 on a failure | `doctor_reports_health_and_says_how_to_fix_problems` |
| `update` refuses unsigned binaries and builds without a pinned key | `update_refuses_unverifiable_binaries` |
| Signature, platform, replay and comment checks; staged install keeps the old binary | `crates/cerag-daemon/src/update.rs` tests |
| Frames, oversized frames, version compatibility; private directories; battery detection | `crates/cerag-daemon` unit tests |
| Writes appear under their key only after `flush`; dropping the last handle flushes | `crates/cerag-cas` tests |
| Install to first result from an offline bundle into an empty home | `scripts/install-smoke.sh` (CI job `install-smoke` on Linux) |

## Measurements

All on an Apple M1 (8 cores, 16 GB) running on battery with a load average of 3 to 6, release build.

| Measure | Result | Target |
|---|---|---|
| Initial index, 1.12 million lines (4,002 files, 56 MB of crates from the cargo registry) | 16.1 s, peak 326 MB | ≤ 5 min for 1 million lines (Section 8.13) |
| Initial index, 8.85 million lines (14,726 files, 345 MB: the whole local cargo registry) | 73.3 s, peak 831 MB | — |
| Index size, lexical plus facts | 1.6× and 1.05× the source | ≤ 3× |
| Base index, 20,000 small files | 35 s (374 s before batched durability) | — |
| Overlay update after one save, 20,000 files | p50 125 ms, p95 130 ms | 2 s at p95 (ING-061) |
| Daemon memory serving the 8.85-million-line index after mixed queries | 437 MB (indexer 11 MB idle) | ≤ 1.5 GB for class M |
| Idle CPU, daemon plus indexer, 10 s | 0.1% | < 1% |
| Install to first result, offline bundle, empty home (macOS) | 2.4 s (3.4 s to the first indexed result) | "minutes" |

The 1.5 GB budget holds for the worst case measured: the daemon at 437 MB plus the indexer's 831 MB
peak during a full index of 8.85 million lines.

## Known gaps

- **Not yet measured:**
  - a full class M repository (100,000 files);
  - a day of normal work (the idle window is 10 seconds);
  - clean Linux and WSL 2 machines. CI covers Linux in the `install-smoke` job, which is new with this
    phase.
- **Release workflow not yet run.** The four-platform matrix, notarisation and bundle have not run;
  a manual run of the workflow is the first test.
- **No release key yet.** `cerag update` refuses until the minisign key exists and is pinned. Code
  signing and notarisation need an Apple Developer account. Both are open decisions.
- **Battery back-off delays freshness.** On battery, save-to-searchable can take up to 10 seconds,
  beyond ING-061's 2 seconds. This is the trade-off NFR-004 asks for; results report the overlay's age.
- **Not checked on Linux.** The memory and CPU readings use `/proc` there and `ps` on macOS. The
  Linux paths are covered by unit tests on fixture files, not on a Linux machine.
