# Merge-queue overlays (INC-094)

**Decision: ENABLE as a command (`cerag queue`). Not yet driven by the server's pipeline.** It reuses the
pull-request overlay machinery (INC-021). It costs one overlay per queued entry, each processing only the paths
that differ from the base, and nothing when no queue exists.

## What it does

`cerag_catalog::queue::update_queue` and
`cerag queue [PATH] [--base BRANCH] [--remote NAME] [--name REPO] [--json]`:

1. **Read the queue.**
   - It reads `gh-readonly-queue/<base>/pr-<N>-<sha>` branches. These are GitHub's merge-queue branches,
     taken from local heads or from `refs/remotes/<remote>`.
   - It orders them by commit ancestry: an entry's merge-group commit holds every entry ahead of it.
   - It keeps at most 32 entries.
   - It drops, with a warning, an entry that does not build on the one ahead of it (a queue being rebuilt)
     and a pull request queued twice.
2. **Build overlays.**
   - Each entry gets an overlay over the base tip's generation, published as `queue/<base>/pr-<N>`. The base
     tip's generation is ingested first if missing.
   - `queue/<base>` names the last entry: the base as it will be when the whole queue lands.
   - An entry whose commit has not changed is not rebuilt.
3. **Prune.** Refs of entries that left the queue are deleted, and all queue refs go when the queue is empty.

Every read tool takes the refs as they are (`ref: "queue/main"`). That answers "what will main be?"
(INC-094).

## Evidence

- **`crates/cerag-catalog/tests/overlay.rs`, on a local repository** with a two-entry queue: pr-11 then pr-7,
  with pr-7 built on pr-11.
  - The order is pr-11 then pr-7. Branches for another base and non-queue branches are ignored.
  - `queue/main/pr-11` finds pr-11's new function but not pr-7's change.
  - `queue/main/pr-7` finds both, and no longer finds the text pr-7 replaced.
  - `queue/main` is pr-7's generation, and `main` is untouched.
  - A second update rebuilds nothing.
  - When pr-11 merges, its ref is removed and pr-7's stays. When the queue drains, every queue ref goes.
- **A queue being rebuilt.** An entry not built on the one ahead of it is left out with a warning.
- **CLI smoke run** on a scratch repository. `cerag queue` published `queue/main/pr-5`, and
  `cerag search queued --ref queue/main` found the queued function while `main` did not.

## Limits

- **No host polling.** The server's pipeline does not yet watch the host for queue changes; the pull-request
  overlays do. Run `cerag queue` after `git fetch`, or from a hook.
- **GitHub naming only.** GitLab merge trains use other ref names.
- **Inherited labels.** Overlays built from commits report freshness against `HEAD` and label citations
  `@worktree`, as pull-request overlays do today. A queue overlay showed "lagging (1 commits behind)". This is
  cosmetic, but it should name the queue entry.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
