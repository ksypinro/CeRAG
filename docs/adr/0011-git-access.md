# 0011. Git access: the hardened `git` binary first, gitoxide later

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan Section 5.3, "Git access"
- **Owners:** Indexing lead
- **Review date:** BP-16 (history and blame), or earlier if Git calls dominate indexing time

## Context

The plan proposed `gix` (gitoxide) for reads and diffs, with the `git` binary for rare operations, and a
spike on blame and rename-aware diff performance. BP-06 needs: hardened clone and fetch, partial clones,
ref resolution, recursive tree listing with modes and sizes, and fast blob reads. It must never run hooks,
filters, diff drivers or anything else a repository configures.

## Options

| Option | Pros | Cons |
|---|---|---|
| `git` binary, hardened, with a persistent `cat-file --batch` reader | Git's own correctness and protocol support; partial clones and promisor fetches just work; no large dependency | A subprocess per operation (except blob reads); output must be parsed |
| `gix` for everything | In-process, no parsing | Large dependency with a fast-moving API; partial-clone and protocol support less mature; more code to harden |
| `git2` (libgit2) | Mature C library | C dependency; weaker partial-clone support; OpenSSL on Linux unless carefully configured |

## Decision

Use the `git` binary behind the `cerag-git` interface. Every call runs with an isolated configuration
(no system or global config, hooks disabled, fsmonitor off, protocol allowlist, no submodule recursion)
and never checks out a working tree, so no filter or driver can run. Blobs are read through one
long-lived `git cat-file --batch` process per repository.

## Consequences

`cerag-git` hides the implementation, so `gix` can replace individual operations later where profiling
shows Git calls dominate. BP-16 revisits this for blame and rename-aware history, where the plan expected
`gix` to matter most.

## Review (BP-16)

Kept. Rename-aware history, syntax-level diffs and co-change read history through one
`git log -z --raw -M --no-abbrev` process per call (`Repo::changes`) and old blobs through the existing
`cat-file --batch` reader. Mining 2,000 commits is one process, and the answer is cached per HEAD, so
process start-up does not dominate. Blame still runs `git blame --porcelain`. Revisit with `gix` if a
persisted history index (the plan's backfill) makes per-commit tree diffs the bottleneck.
