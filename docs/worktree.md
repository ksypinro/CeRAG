# Working-tree overlay and snapshots (BP-10)

Agents work in a dirty working tree. CERAG makes that tree searchable within seconds of a save, and makes
any working state citable and restorable as a commit.

Code: `crates/cerag-catalog/src/overlay.rs`, `crates/cerag-git/src/worktree.rs`,
`crates/cerag-daemon`.

## Overlays

An overlay generation is the working tree described as a **base generation plus the paths that differ**
(ING-060).

1. **Base.** The generation for `HEAD`, or for the nearest of its last 500 ancestors that has one, plus
   the diff since (ING-063). `cerag status` says which.
2. **Changes.** Read from Git against the base commit: modified, added and deleted tracked files, plus
   untracked files that are not ignored. Reads use `--no-optional-locks`, so the user's `.git/index` is
   not rewritten.
3. **Same keys as commits.** Changed files are hashed into the object database with `--no-filters`. Their
   blob IDs are exactly what a commit of the same bytes gets, so every segment is reused when the work is
   committed (ING-062).
4. **Only changed files are processed.** Classification, scan, parse and lexical document run on them
   alone, reusing caches. The manifest is the base's, patched along changed paths only
   (`manifest::apply`, tested equal to a full rebuild).
5. **Mutation layer** (INC-091). A small shard holds the changed files, and tombstones (`path` and old
   blob) hide their base versions. Search reads the base shards and the overlay shard together.
6. **Control files.** If `.cerag.yaml`, `.ceragignore` or any `.gitattributes` changed, every file is
   reclassified against the working tree's control files, and the overlay shard replaces the base
   shards.

Overlays are published under the catalogue ref `worktree/<workspace>`. `cerag search` uses that ref by
default when it exists. Overlays never leave the machine (ING-064): there is no upload path, and segments
are local.

## Watching

`cerag watch`:
- **First run.** It indexes `HEAD` if nothing is indexed, builds the overlay, and keeps it current.
- **Batching.** Events are debounced into batches: a batch closes after 150 ms of quiet or 1 s in all. An
  event storm (more than 2,000 paths, such as a checkout) is one batch.
- **Events only trigger.** Each batch triggers one overlay update, which compares the working tree with
  Git. Lost or coalesced events cannot leave the overlay wrong.
- **What counts inside `.git`.** Only `HEAD`, `packed-refs` and `refs/` (except `refs/cerag/`), so
  checkout, commit, pull and rebase are noticed. Object writes are ignored.

`cerag watch --once` updates the overlay once and exits. From BP-12 the daemon's indexer does the same
for every repository an agent uses, so `cerag watch` is only needed without the daemon
(`docs/daemon.md`).

## Snapshots and restore

**`cerag snapshot`** (ING-091) records the working tree as a commit whose parent is `HEAD`, under
`refs/cerag/snapshots/<workspace>/<seq>`:
- It is built in a temporary index from `HEAD` plus the changes, hashed without filters, then
  `write-tree` and `commit-tree --no-gpg-sign` run with a fixed CERAG identity.
- The user's index, staging area and branches are not touched.
- The newest 100 snapshots per workspace are kept.
- It warns when a remote is a mirror, or pushes `refs/*`, because only such remotes would publish
  snapshot refs.

**`cerag restore N`** (INC-093):
1. It first snapshots the current state.
2. It then makes the working tree match the snapshot byte for byte: it writes blobs raw with their modes
   and symlinks, removes files the snapshot does not have, and refuses unsafe paths.
3. The index, `HEAD` and ignored files are left alone.

Snapshot commits are ordinary commits. They can be indexed (`cerag index --rev <sha>`) and cited.

## Merge-queue overlays (INC-094, BP-56)

`cerag queue [PATH] [--base BRANCH] [--remote NAME] [--json]` builds overlays for a merge queue into BRANCH.
It reads GitHub's `gh-readonly-queue/BRANCH/pr-N-SHA` branches, local or under the remote.

- **Refs.** Each entry gets `queue/BRANCH/pr-N`, an overlay of its merge-group commit over the base tip.
  `queue/BRANCH` names the last entry: the branch as it will be once the queue lands.
- **Order and pruning.** Entries are ordered by ancestry. Entries that leave the queue lose their refs, and
  unchanged entries are not rebuilt.
- **Using them.** Pass `ref: "queue/main"` to any read tool.
- **Not automatic yet.** The server does not poll for queue changes; run `cerag queue` after `git fetch`.

The record is `docs/eval/bp56/merge-queue.md`.

## Evidence

| Claim | Test |
|---|---|
| Changed, added and untracked code is searchable; old and deleted versions are hidden; unchanged files come from the base; secrets in uncommitted files are masked | `crates/cerag-catalog/tests/overlay.rs` |
| Committing the work unchanged reuses its segments (no rescans) | same |
| HEAD ahead of the index: ancestor plus diff, then exact once HEAD is indexed | same |
| Control-file changes reclassify | same |
| `manifest::apply` equals a full rebuild (200 random rounds) | `crates/cerag-catalog/tests/manifest.rs` |
| Snapshot and restore round-trip byte-exact: binary, CRLF, executable, symlink, nested, untracked and deleted files; a clean filter never runs; the user's index and branches are untouched | `crates/cerag-git/tests/snapshots.rs` |
| Snapshot refs never appear in `git push --dry-run` for default, current, matching, `--all`, `--tags` and `--follow-tags` pushes; mirror remotes are reported | same |
| A 3,000-file event storm is one batch | `crates/cerag-daemon` unit tests |
| End to end, `cerag watch` makes a save searchable through `cerag search` | `crates/cerag-cli/tests/index.rs` |

## Latency (ING-061: 2 s at p95)

| Setup | p50 | p95 |
|---|---|---|
| Save to searchable through the real watcher and a fresh `cerag search` process; small repository, debug build | 0.57 s | 0.59 s |
| One save to overlay published, 20,000 files, release build, Apple M1 (load average 4.5) | 174 ms | 583 ms |

## Known gaps

- **Not measured at class M or on the pilot repositories.** The 20,000-file run is the largest so far.
  Snapshot and restore on the three pilot repositories needs D12.
- **Base indexing was slow; fixed in BP-12.** 20,000 small files took 374 s because every stored
  segment was synced to disk. Batched durability brought this to 35 s (`docs/storage.md`).
- **Updates block the watch loop.** A long overlay update (for example, after a checkout of tens of
  thousands of files onto an unindexed commit) runs on the watch loop. Events keep queueing and coalesce
  into the next batch, so nothing is lost, but the update itself takes as long as processing those files.
  Since BP-12 this runs in the daemon's background indexer, never in the process that answers queries.
- **Restore leaves the index.** Restore does not update `.git/index`, so `git status` shows the restored
  files as changes relative to the index, as after any manual edit.
