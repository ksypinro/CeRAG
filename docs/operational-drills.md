# BP-50 local operational drills

Run these drills quarterly and use the MCP compatibility drill before each release. The fixtures create
disposable repositories, catalogues and indexes. The Postgres option creates its own Docker Compose
project on a dynamically assigned loopback port.

## Run and record

```sh
python3 scripts/bp50-drills.py
python3 scripts/bp50-drills.py --only chaos --only mcp
python3 scripts/bp50-drills.py --full --only load
python3 scripts/bp50-drills.py --full --only large-repo
python3 scripts/bp50-drills.py --only postgres
```

The default run uses the smoke fixtures. `--full` selects the one-hour load and class L Git fixtures.
`--postgres` adds tenant-wide rollback and point-in-time recovery to a run that omits `--only`.
The runner uses the pinned Rust toolchain and the existing local Cargo cache. The Postgres drill needs
Docker Compose with support for `!override`, access to a local Docker daemon, and the
`postgres:17-alpine` image already installed.

Each run writes `target/bp50/drill-*/summary.txt` and one log per command. The summary marks working
tree changes and records elapsed command time. Use the test logs for measurements that exclude build
time. The runner exits `0` when all selected checks run and pass, `1` on a failure, and `2` when a
selected check is unavailable. A smoke run can pass while the full-size and Postgres checks are
skipped by design. Keep the summary and logs with the release evidence. Record the fixture size,
commit or query rate, latency and recovery timings, and the owner of each open result.

## Load and large repositories

- **REL-020.** The existing fleet workload exercises ranked and symbol queries with one-repository,
  multi-repository and fleet-wide scopes. The full run schedules 200 queries/s for 60 minutes against
  1,000 synthetic repositories, using 100 queries/s as the fixture peak. Check the achieved rate,
  zero errors and partial responses, and the reported p50/p95 by mode. The test asserts the existing
  fleet p95 limits of 300 ms for ranked single-repository search, 100 ms for symbol search, and
  500 ms for ranked multi-repository search. Other tool and transport latency objectives still need
  measurements on a representative stack before release.
- **REL-021.** The full fixture indexes 100,001 Python source files in ten projects from Git into an
  empty catalogue. It then delivers ten commits at one-second intervals against a fixture baseline of
  one commit per ten seconds. The test reports initial indexing time, final-commit lag for lexical and
  graph watermarks. Vector and precise layers remain unconfigured in this fixture. If the final head
  stalls, inspect the per-layer watermark and queue before
  adjusting worker capacity. Re-run at the same rate to verify recovery. The smoke run uses 200 files.

### One-hour soak result

**Passed on 2026-12-10 (Asia/Dhaka).** One local query node served 1,000 synthetic repositories at
**200 queries/s** for **3,600.0 seconds**. All **720,000 queries** succeeded, with **0 errors** and
**0 partial responses**. The run passed the 190 queries/s minimum and all configured p95 limits.
Latency includes time spent waiting from each query's scheduled start.

| Query type | p50 | p95 | Configured p95 limit |
|---|---:|---:|---:|
| Ranked search, 1 repository | 7.06 ms | 10.67 ms | 300 ms |
| Ranked search, 10 repositories | 7.66 ms | 10.94 ms | 500 ms |
| Symbol search, 1 repository | 12.04 ms | 17.44 ms | 100 ms |
| Fleet-wide symbol search | 35.28 ms | 44.42 ms | — |

The run used the BP-50 working tree based on `4119d0c`. Local output is in
`target/bp50/drill-k00a9xh7/summary.txt` and `target/bp50/drill-k00a9xh7/twice-peak-one-hour.log`.
Representative fleet-scale load and the remaining tool and transport latency measurements are open.

## Index lag and corruption

For a local server with operator access, inspect status first. Use the deployment's configuration,
tenant and repository names when following the procedures below.

```sh
cerag server admin status --config FILE --repo REPO
cerag server admin pause REPO --config FILE --reason "index-lag drill"
cerag server admin resume REPO --config FILE
cerag server admin reindex REPO --config FILE
cerag server admin audit REPO --config FILE --files 20
```

| REL-023 scenario | Observe | Recover and verify |
|---|---|---|
| Indexing paused | Publish another commit to the fixture while indexing is paused. Record when the lagging and stale alarms fire. Check that queries continue reading the last published generation. | Resume indexing and reconcile if the queued work is deferred. Check that the latest head is served and the freshness recovery is emitted. Record elapsed time from resume. |
| Webhook lost | Omit the latest push delivery. Compare the host branch head with the published head. | Run or wait for reconciliation. Check that it publishes the latest commit and that a second reconciliation queues nothing. Record elapsed time from reconciliation start. |
| Embedder times out | The drill's local provider returns a timeout after a controlled wait. Confirm that search returns lexical results and exposes the degradation in its notes. | Restore the provider and repeat the same query. Confirm dense results and record the recovery latency. This verifies query fallback at the provider boundary. |
| Segment corrupted | Run the audit sampler and record the affected path and segment. | Restore a known-good object from versioned storage, or rebuild the affected index from Git. Run the audit and a canary again before closing the incident. The fixture times detection and repeat audit on a repaired facts segment. |

The automated worker-pause drill exercises pipeline pause and resume in process. The interrupted
publisher drill checks that the catalogue never exposes a half-published generation.

## Rollback, revert and recovery

- **REL-024, bad extractor.** Pause rollout, identify the affected extractor and dry-run the rollback.
  Review proposed moves before applying them. Retain the plan and actual move count. If a ref has no
  good predecessor, rebuild it. For conflicts with publication, pause the publisher and rerun the
  plan. Check canaries and record the time until all affected refs are healthy. The Postgres fixture
  exercises 600 refs across 300 repositories with a 15-minute apply limit. The smoke run exercises a
  local ref and an interrupted publish.

  ```sh
  cerag server admin rollback --config FILE --extractor BAD_VERSION --dry-run
  cerag server admin rollback --config FILE --extractor BAD_VERSION
  cerag server admin canary run REPO --config FILE
  ```

- **REL-024, merged change.** Identify the merge and its first parent. Create a revert on a new branch
  from the current base, run verification, and submit it for ordinary human review with a link to the
  original change. For a merge commit, use `git revert -m 1 MERGE_SHA` after confirming the first
  parent is the protected base. Use `git revert COMMIT_SHA` for a squash commit. The fixture locally
  merges a managed edit, reverts it, and verifies that the original tree is restored.
- **REL-025.** Follow the [catalogue backup and restore procedure](server-storage.md#backup-and-restore-inc-064-nfr-032)
  into an empty destination. Confirm the expected ref, commit and citations before routing traffic.
  For any repository with missing segments, index the pinned Git commit into empty storage and compare
  its manifest with the restored generation. The fixture records time to restore and verify the
  manifest through an empty cache, then time to rebuild from Git. The Postgres drill additionally
  verifies point-in-time restore by checking observations on either side of the recovery target.

## Tenant write switch and MCP

- **REL-026.** Follow the [write switch procedure](proposer-policy.md#write-switch). Add the tenant to
  the `tenants` array and atomically replace the file. Preserve any other disabled entries. Time from
  activation to the first refused write in each repository. Check an already admitted run, confirm
  its workspace is unchanged and confirm reads still work. A previously dispatched request may finish,
  so also check in-flight operations and upstream activity. Clear the tenant entry only after the
  incident owner approves reopening writes. The fixture exercises two separate repositories in one
  tenant and requires denial in under 60 seconds.
- **REL-066.** Run `--only mcp`. The stdio checks cover the `2025-11-25` handshake and the `2026-07-28`
  stateless flow. The HTTP check sends both revisions to the same server, calls the same symbol tool,
  and verifies that the two clients get the same citation. Keep failures tied to the tested revision
  and transport.

The independent penetration test and the write pilot are post-development. Use the local evidence
alongside the [release gates](../requirement.md#173-stage-gates) when reviewing readiness.
