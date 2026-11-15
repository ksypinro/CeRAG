# Storage: Git access, segments, manifests and generations (BP-06)

Server deployments keep the same index on Postgres and object storage: see
[server-storage.md](server-storage.md) (BP-22).

This page describes how CERAG stores an index on disk and how a generation is published, rolled back and
collected. The decisions behind it are in [ADR 0011](adr/0011-git-access.md) (Git access) and
[ADR 0012](adr/0012-segment-encoding.md) (segment encoding).

## Layout

```
$CERAG_HOME/index/            (default ~/.cerag/index)
  segments/ab/cd/<64 hex>     sealed objects: manifest nodes and, from BP-08, fact segments
  catalog.sqlite              generations, refs, ref history, observations, pins (WAL mode)
```

A sealed object is `CRSG` + format version + codec + BLAKE3 checksum + length + zstd(postcard). The
checksum is verified on every read. Objects are written to a temporary file in their final directory
and renamed into place only once synced. From BP-12 the syncs are batched: one `flush` before each
generation or overlay is published syncs every pending file in parallel, renames them, syncs the
directories, and on macOS issues one `F_FULLFSYNC`. A crash can lose unpublished writes but never leaves
a torn object under its key. This cut base indexing of 20,000 small files from 374 s to 35 s.

## Keys

| Object | Key |
|---|---|
| Fact segment | `derive_key("cerag segment key v1", len‖blob_oid ‖ len‖path_class ‖ len‖extractor_id ‖ extractor_version ‖ len‖config_hash)` |
| Manifest node | `derive_key("cerag manifest node v1", canonical postcard bytes of the node)` |
| Generation ID | `g-` + 26 hex of `derive_key("cerag generation id v1", repo, commit, kind, root, layers, extractor set, config hash, model versions)` |

The generation ID leaves out the creation time and the parent, so ingesting the same commit with the same
settings gives the same ID on any machine (ING-005).

## Manifests

A manifest is a Merkle tree. Each directory node lists its entries sorted bytewise by name; an entry is
a child node key or a file record (blob ID, size, mode, class flags, language, segment keys). Changing one
file rewrites only the nodes on its path, so generations share almost all nodes, and `diff` walks only
subtrees whose keys differ. A property test checks `diff` against a brute-force comparison.

## Publish, rollback and history

Publishing inserts the generation row and moves the ref pointer in **one SQLite transaction**, with a
compare-and-swap on the ref's version number. A writer that read an old version gets a conflict and
changes nothing. A crash before commit leaves the old generation serving; the manifest nodes the crashed
ingest wrote are unreferenced and are swept by garbage collection after the grace period. A CLI test kills
the process inside the transaction to prove this.

Every move is appended to `ref_history`. Rollback moves the pointer back to the generation it pointed at
before its last move (or to a named generation). It rebuilds nothing; the test bound is 10 ms.

`ref_observation` records each commit a ref was seen at, so a force push is visible: the new commit gets
a new generation and the old one stays readable until garbage collection.

## Garbage collection

Retained: every ref's current generation, the last `keep` distinct generations in each ref's history
(default 5), and pinned generations (`Catalog::pin`, for overlays, runs and attestations in later phases).
Mark walks each retained manifest and its file segments; sweep deletes other objects older than the grace
period (default one hour), which protects ingests in progress.

## Hostile repositories

Nothing is checked out, and every Git call runs with an isolated configuration: no system or global
config, hooks pointed at `/dev/null`, fsmonitor off, a protocol allowlist (HTTPS, SSH, and `file` for local
repositories), no submodule recursion, no credential helpers or prompts. Paths with `..`, a `.git`
component (any case) or control characters are skipped and counted. Symlinks are recorded with their
target, never followed. Submodules are recorded as commit pointers; Git LFS pointer files are flagged.

## Differences from the plan

- The plan named a `repository` table and a `segment_ref` table. Repository names live on each row, and
  garbage collection marks by walking retained manifests, so neither table is needed yet. `segment_ref`
  returns if marking becomes too slow on large indexes.
- Git access uses the hardened `git` binary rather than `gix` (ADR 0011).
- The Postgres catalogue for servers is BP-22.

## CLI

```
cerag index [PATH] [--rev REV] [--ref NAME] [--name REPO]
cerag generations [PATH] [--name REPO]
cerag rollback [PATH] --ref NAME [--to GENERATION] [--name REPO]
cerag gc [--keep N] [--grace-secs S]
```
