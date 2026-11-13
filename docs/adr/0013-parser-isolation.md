# 0013. Parser isolation: worker processes with resource limits and a seccomp denylist

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan BP-08, "Isolation"; requirements SEC-002, SEC-051; controls C-08, C-09
- **Owners:** Indexing lead, Security lead
- **Review date:** BP-36 (sandbox), or when a grammar crash or escape is reported

## Context

Grammars are third-party C code (SEC-041) run on untrusted input. A crash, a hang or a memory blow-up in
one grammar must cost one file, not the indexer, and a compromised parser must not be able to reach the
network, start processes or touch files.

## Options

| Option | Pros | Cons |
|---|---|---|
| In process, with tree-sitter's cancellation only | Fastest; no IPC | A segfault or abort in a grammar kills the indexer; no memory limit; no system-call restriction |
| Worker processes with rlimits and a seccomp **allowlist** | Strongest | The allowlist must track every syscall Rust std, the allocator and libc use on each kernel and architecture; a missed one kills workers in production |
| Worker processes with rlimits and a seccomp **denylist** (chosen) | Blocks the capabilities an attacker needs (network, exec, open, file-system changes, kernel facilities); robust to allocator and libc changes | Less strict than an allowlist: syscalls not listed stay available |
| WebAssembly-compiled grammars | Memory-safe by construction | Grammar build pipeline per language; 2–5× slower; not available for all grammars |

## Decision

Parse in worker processes (`cerag __parse-worker`). Each worker, before reading its first job:

- sets `RLIMIT_CORE=0`, `RLIMIT_CPU=600 s` and, on Linux, `RLIMIT_AS` (2 GiB by default);
- on Linux, installs a seccomp filter that makes `socket`, `connect`, `bind`, `sendto`/`recvfrom`,
  `execve`, `clone`/`fork`, `ptrace`, `open`/`openat`, every file-system mutation, `mount`, `bpf`,
  `memfd_create`, `io_uring_setup`, `userfaultfd`, keyring and module syscalls fail with `EPERM`.

The parent sends length-prefixed jobs, kills a worker that misses its deadline (30 s by default; the
parse itself has a 2 s budget through tree-sitter's progress callback), and replaces one that dies. The
failed file is recorded and keeps its other facts.

Tests and tools may run extraction in process (`Isolation::InProcess`).

## Consequences

- A grammar crash or hang is contained (tested with deliberate abort and hang jobs).
- macOS and Windows get resource limits but no system-call filter; production indexers run on Linux.
- The denylist is reviewed when grammars or Rust change; an allowlist can replace it once the worker's
  syscall set is measured across supported kernels (tracked for BP-36).
- IPC adds copying; facts are postcard-encoded and small relative to parse cost.
