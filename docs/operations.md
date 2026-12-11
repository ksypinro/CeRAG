# Freshness, rollback and index migrations (BP-25)

Detect when the index is behind, recover from a bad release in minutes, and upgrade extractors and
models without downtime.

See the [BP-50 local drills runbook](operational-drills.md) for the rehearsal commands, measurements,
and recovery checks.

Code:
- `crates/cerag-catalog/src/{freshness,canary,sample,migrate}.rs`: watermarks, canaries and shadow
  reads, the audit sampler, rollback and migrations. They work on any catalogue (SQLite or Postgres)
  and any segment store.
- `crates/cerag-catalog/src/ingest.rs`: quarantined files.
- `crates/cerag-server/src/ops.rs`: what the pipeline does with them: alarms, pause, poison commits,
  quotas.
- `crates/cerag-cli/src/admin_cmd.rs`: `cerag server admin`.

## Watermarks and freshness (INC-050, INC-051)

For each ref, the watermark compares the newest head the host reported (the latest observation) with
the head of the published generation:
- **lag in commits**, counted in the pipeline's mirror;
- **lag in seconds**, from the first observation the index has not caught up with;
- **per layer** (lexical, graph, vector, precise): the newest generation of the ref in which that
  layer is ready, and whether it is at the observed head. A layer built later shows its own lag.

The policy classifies a ref as `fresh`, `lagging` or `stale` (`[pipeline.freshness]`; defaults: lagging
above 2 minutes, stale above 15 minutes or 20 commits). The pipeline's watcher checks every configured
repository every `watch_secs` (30 seconds by default). It raises an alarm when a ref gets worse and a
recovery when it gets better. Tool results carry the same classification per call, as before
(`scope.freshness`).

**Derived metrics (INC-014).** Co-change and importance are computed at the commit a call resolves to,
which the result's scope names. Their staleness is the ref's.

## Alarms

Alarms are structured log lines, `cerag::alerts`, which the log pipeline routes to on-call. Each has
a kind, a repository and ref, a detail, and whether it is a recovery.

| Kind | When |
|---|---|
| `freshness` | A ref becomes lagging or stale, or recovers |
| `canary` | A canary fails after a publish, keeps failing, or passes again |
| `poison` | A commit's index or overlay work failed every attempt |
| `audit` | The audit sampler found a segment that differs from its recomputation |
| `quota` | A push to a new repository was refused by `max_repos` |

## Canaries (INC-053)

A canary is a stored query with known answers: paths that must be among its top results, by ranked
or symbol search. A repository's canaries run against each newly published `HEAD` generation. Their
last outcome is kept (`cerag server admin status`), and a failure raises an alarm.

```bash
cerag server admin canary add github.com/acme/shop --config FILE --name checkout --query "checkout total" --expect app/checkout.py
```

## The audit sampler (INC-052)

The watcher picks one repository per round (rotating) and recomputes `audit_files` sampled files of
its `HEAD` generation (20 by default):
- the scan and the facts are rebuilt from the commit in a scratch store;
- their payloads are compared with what the index holds.

A difference is corruption in storage or an extractor that is not deterministic. It raises an alarm;
the generation should then be rebuilt or rolled back.

`cerag server admin audit REPO --files N` runs one on demand.

## Poison inputs (INC-054)

**Files.**
- **Quarantine.** A file whose parse fails twice (the same blob with the same extractor) is
  quarantined. Later ingests skip it, with a `quarantined` marker in its manifest record and a count
  in the generation's statistics (`index_status` shows it when non-zero).
- **What remains.** Its scan, classification and lexical text remain.
- **Publication** is never blocked.

**Commits.** A commit whose index or overlay work fails every attempt is recorded as poison: stage,
ref, the last error, when. Later work for it is skipped, and newer commits are indexed as usual. It
shows in `admin status`.

## Rollback (INC-061)

`cerag server admin rollback (--extractor SET | --model NAME=VERSION | --config-hash HASH) [--repo NAME]... [--dry-run]`

- **What moves.** Every ref in scope (named repositories, or the whole tenant) whose current
  generation the selector matches moves to the newest earlier generation in its history that it does
  not match.
- **How.** Each move is one compare-and-swap pointer move.
- **Dry run.** `--dry-run` lists the moves first, the card's fallback against selecting the wrong
  generations.
- **Reported, not moved.** Refs with no earlier unaffected generation (to rebuild), and refs that lost
  a race with a concurrent publish (run again).

`cerag rollback --extractor` does the same on a local index.

## Side-by-side migrations (INC-070 to INC-072, NFR-064)

A new extractor, chunker or model version builds new generations beside the old ones:

1. **`admin migrate plan --id ID`** estimates the cost from the current generations' file counts
   (refs, files, bytes, seconds at `--files-per-sec`).
2. **`admin migrate build --id ID [--budget N] [--pause-ms N]`** builds candidates for at most `N` refs
   per run, pausing between them. Candidates sit at `<ref>@candidate/<id>`. The old generations keep
   serving, and cached segments are reused where extractors did not change. Run it again until
   nothing remains.
3. **`admin migrate compare --id ID [--query Q]...`** runs shadow reads: each query, and each
   repository's canaries, on both generations. It reports the overlap of their top results, and the
   queries below 0.8.
4. **`admin migrate switch --id ID`** moves each ref to its candidate (one pointer move), pins the old
   generation for rollback, and removes the candidate ref. A ref whose head moved after its candidate
   was built is reported, not switched.
5. **`admin migrate abort --id ID`** removes the candidates instead.

Each generation is built by one ingest with one extractor set, so its layers never mix versions
(INC-071).

**Upgrades (NFR-034).**
- **Catalogue.** Each release reads the previous release's catalogue: new tables are created in place,
  and new record fields default when absent (tested by
  `catalog.rs::the_previous_schema_opens_and_upgrades`).
- **Tool contract (INC-073).** It is versioned (`docs/tools/manifest-versions.txt`). Adding tools or
  optional parameters is a minor version. Removing or renaming them is a major version, and the old
  form keeps working for one minor release with a deprecation note in the tool description.

## Administration (NFR-062)

| Task | Command |
|---|---|
| Status: watermarks per ref and layer, pause, poison commits, canaries, quota | `cerag server admin status --config FILE [--repo NAME]...` |
| Pause and resume indexing of a repository (work is deferred, so freshness alarms fire) | `admin pause REPO --reason TEXT`, `admin resume REPO` |
| Re-index: a reconciliation at interactive priority (JetStream deployments) | `admin reindex REPO` |
| Rollback | `admin rollback …` |
| Canaries | `admin canary add\|list\|remove\|run` |
| Audit sample | `admin audit REPO` |
| Migrations | `admin migrate plan\|build\|compare\|switch\|abort` |
| Garbage collection | `cerag server gc` |
| Quota | `[pipeline] max_repos` |

Every change is written to the tenant's audit log. Commands that do not read segments need only the
catalogue, not object-storage credentials.

## Evidence

| Claim | Evidence |
|---|---|
| A paused repository falls behind and raises its alarms within the thresholds: lagging after 1.29 s against a 1 s threshold, stale after 3.48 s against a 3 s threshold, checked every 200 ms. Per-layer watermarks and the commit count are reported. Resuming catches up and reports the recovery | `crates/cerag-server/tests/operations.rs` `a_paused_repository_raises_freshness_alarms_within_the_thresholds_and_recovers` |
| Canaries run after each publish, alarm on failure, report recovery | `canaries_run_after_each_publish_and_alarm_on_failure` |
| A poison commit is skipped; the next one publishes | `a_poison_commit_is_skipped_and_never_blocks_newer_ones` |
| The quota holds; the audit sampler is clean on a clean index | `the_repository_quota_holds_and_the_audit_sampler_is_clean` |
| Tenant-wide rollback on Postgres over TLS: 600 refs in 300 repositories, planned in 3.9 s and applied in 5.3 s (target 15 minutes) | `crates/cerag-server/tests/pg_conformance.rs` `pg_rollback_across_a_tenant` |
| Canaries, shadow reads, the audit sampler finding a corrupted segment, quarantined files, a throttled migration built beside the old generations then switched, rollback by configuration with a dry run, aborted migrations | `crates/cerag-catalog/tests/operations.rs` |
| The previous catalogue schema opens and upgrades | `crates/cerag-catalog/tests/catalog.rs` |
| Admin commands against Postgres: canary add, list and remove, pause, status, resume, rollback dry run, each audited | run by hand against the compose services |

Measured locally on synthetic repositories; staging repositories (D12) are the real measure.
