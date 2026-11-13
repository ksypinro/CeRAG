# 0016. Local daemon: one per user over a Unix socket, a separate background indexer, minisign updates

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan BP-12 (local daemon packaging)
- **Owners:** Platform
- **Review date:** BP-22 (server mode), or when native Windows (P2) is planned

## Context

Each agent starts its own `cerag mcp` over stdio. Without sharing, every agent would open its own index,
decode its own shards and watch the same files. NFR-004 requires idle CPU under 1%, at most 1.5 GB for a
class M repository, low-priority indexing and back-off on battery. SEC-044 requires signed updates.

## Decision

1. **One daemon per user.** `cerag daemon run` holds a lock in a private run directory (mode 0700,
   checked for owner and mode) and listens on a Unix socket there (mode 0600). The protocol is one JSON
   object per line. `cerag mcp` is a thin client that forwards tool calls and starts the daemon if none
   runs. A `hello` exchange compares versions and the tool-manifest hash; a client from another build
   replaces the daemon, so an agent never sees tools other than its binary's pinned manifest.
2. **Queries and indexing in separate processes.** The daemon answers at normal priority. A supervised
   child, the indexer, lowers itself before starting threads (nice 10; on macOS the background policy
   through `taskpolicy`, on Linux the idle I/O class through `ionice` when available) and keeps the
   overlays of repositories in use current. Indexing never slows answers, and the indexer can be
   restarted to return memory.
3. **Memory.** Over the cap, the daemon drops decoded caches and the indexer exits after its update and
   is restarted.
4. **Updates signed with minisign.** Releases are also signed keylessly with Sigstore for people and
   CI, but the binary verifies minisign: a 32-byte pinned key, a small pure-Rust verifier
   (`minisign-verify`, no network, works air-gapped), and a signed trusted comment that carries the
   version and platform, which blocks replay and cross-platform swaps.
5. **Batched durability in the segment store.** Writes stay in temporary files until one flush before
   publish, instead of one full sync per object.

## Alternatives considered

- **A daemon per repository or per agent.** Simpler, but duplicates caches and watchers, which breaks
  the memory and CPU targets with several agents.
- **TCP on localhost.** Reachable by every local account and by browsers (DNS rebinding); needs a
  token. A Unix socket in a private directory needs none.
- **Lowering priority per thread inside one process.** Needs platform calls outside the safe Rust
  surface (`unsafe_code` is forbidden), and does not return memory.
- **Sigstore verification inside the binary.** Needs the trust root, certificate checks and often the
  network; heavier than verifying a pinned Ed25519 key.

## Consequences

- One more process for developers to trust (the plan's stated trade-off); `cerag daemon status` and
  `cerag doctor` show what it does.
- Native Windows needs named pipes instead of Unix sockets (P2).
- The release key must be created and held by a person (open decision). Until then `cerag update`
  refuses, and the release workflow skips minisign with a warning.
