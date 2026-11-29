# Code-host connectors and the event pipeline (BP-23)

The shared index stays current from code-host events. Pull requests get overlays, and pull requests and
issues become searchable.

Code:
- `crates/cerag-connectors`: GitHub and GitLab connectors and the HTTP layer they share.
- `crates/cerag-server/src/{gateway,bus,jetstream,pipeline}.rs`: the gateway, the bus and the pipeline.
- `crates/cerag-catalog/src/{artefact,overlay}.rs`: artefacts and commit overlays.
- `crates/cerag-tools/src/tools/issues.rs`: the `issues` tool.

```
webhook ─▶ gateway ─▶ CERAG_EVENTS ─▶ router ─▶ CERAG_WORK ─▶ workers, one consumer per priority
                                                  ▲   fetch ─▶ index │ overlay │ close │ artefact
reconciliation, on a schedule ────────────────────┘
```

## Connectors (NFR-072)

A `Connector` does five things:
- lists a repository's branch heads and default branch;
- reads pull requests (files, reviews, review and conversation comments) and issues (comments);
- says how to fetch the repository;
- verifies webhook deliveries;
- normalises deliveries into events.

The pipeline sees only this interface.

**GitHub** is reached through a read-only GitHub App (contents, metadata, pull requests, issues and
checks: read). A token works too, for local mode.
- **Authentication.** An RS256 JSON Web Token, signed with the App's key using ring, is exchanged
  for an installation token. That token is cached until five minutes before it expires.
- **Webhooks.** HMAC-SHA256 over the raw body, compared in constant time; `X-GitHub-Delivery` is the
  deduplication ID.
- **Events handled:** push, pull request, issues, issue comment, pull request review, review comment,
  installation, member, team and repository.

**GitLab** is reached through a group or project token (`read_api`, `read_repository`).
- **Hooks.** Project webhooks and system hooks. The secret token is compared in constant time;
  `X-Gitlab-Event-UUID` is the deduplication ID.
- **Author association** comes from membership: developer access or higher is internal. Lookups are
  cached per user.
- **System notes** are left out.

**Rate limits**, the plan's main risk, are handled in the shared HTTP layer:
- **Conditional requests.** Every GET sends `If-None-Match` with the last ETag, and a `304` is
  answered from the cache. GitHub does not count `304`s against the limit.
- **Waiting.** A `429`, or a `403` with `X-RateLimit-Remaining: 0` or `Retry-After`, waits for the
  window the host names, up to a cap. Past the cap, the work is rescheduled.
- **Pages.** Listings follow `Link` headers, at most 1,000 pages.

**Fetching.** Credentials reach Git through `GIT_CONFIG_*` environment variables
(`http.extraHeader`), never a command line or a config file. The hardened Git command from BP-04 is
used throughout.

## Gateway

The gateway answers `POST /webhooks/<host>` and does nothing else on the request path:
1. verify the delivery;
2. give it a deduplication ID (`<host>:<delivery ID>`);
3. publish it to `CERAG_EVENTS`;
4. answer.

Responses: `202` (with `duplicate: true` for a redelivery), `401` when verification fails, `400` for a
malformed delivery, `404` for an unknown host, and `503` when the bus is down (the host retries).
Bodies are capped at 25 MiB.

## Bus

The `Bus` trait offers:
- streams that drop duplicate message IDs within a window;
- durable pull consumers;
- ack, delayed nak and terminate;
- redelivery after `ack_wait`, and drop after `max_deliver`.

Two implementations run one conformance suite:
- **`MemoryBus`** for one process (tests, and `nats = "memory"`);
- **`JetStream`**, a small synchronous NATS protocol client. It publishes with `Nats-Msg-Id`, pulls
  with `$JS.API.CONSUMER.MSG.NEXT`, and settles through the `$JS.ACK` reply subject. The connection
  is plain TCP inside the deployment's network.

## Pipeline

**Router.** Each event becomes work items:
- a push becomes *fetch, then index*;
- a pull request opened or updated becomes *fetch, then overlay*, plus *artefact*;
- a closed pull request becomes *close*, plus *artefact*;
- issues and discussion become *artefact*;
- a new or renamed repository becomes *access* and *reconcile*;
- membership, team and visibility changes become *access*, the permission re-read (BP-24);
- a deleted repository, or one removed from the installation, becomes *forget* (BP-24).

An item's deduplication ID is the hash of its content, so a redelivered event adds nothing (INC-002).
*Access* and *reconcile* items carry the time they were asked for. Identical items would otherwise
collapse for the work stream's two-minute duplicate window: before BP-24 this stretched any
reconciliation interval shorter than two minutes to two minutes, and it would have swallowed a second
permission change within the window.

**Priorities (INC-003).** One subject and one consumer per class, each with its own concurrency
(default 4, 2, 2, 1, 1):
1. interactive;
2. pull requests;
3. default branch;
4. other branches;
5. backfill.

**Fetch.** Updates the repository's bare mirror with its branches and pull-request heads
(`refs/pull/*/head`, or `refs/merge-requests/*/head` on GitLab), then publishes the follow-up items.

**Index.** Idempotent by commit, because generation IDs are content hashes. The default branch is
published as `HEAD`; other branches only with `all_branches`.

**Coalescing (INC-004).** An index or overlay item waits out the window (2 seconds by default), then
runs only if the mirror's ref still points at its commit. Otherwise a newer push superseded it, and
the newer item does the work. The same check makes reordered deliveries harmless. Intermediate
commits stay in the mirror, so their history metadata is available, but they are not indexed.

**Pull-request overlays (INC-021, INC-024).**
- Built over the generation of the merge base, which is indexed first if missing (`pull/<n>/base`).
- Only the paths that differ are processed; everything else is shared with the base, so N branches
  cost their differences (INC-020).
- Published as `pull/<n>`, and removed with their history when the pull request closes, so garbage
  collection can reclaim them.
- Capped per repository (50 by default), evicting the least recently updated. An evicted overlay is
  rebuilt on its next update.

**Artefacts (ING-040, ING-041, ING-045, ING-046).** Each pull request or issue is re-read from the
host and upserted.
- Every entry keeps its author's association and trust class: `R2` inside the organisation, `X`
  outside.
- Descriptions are capped at 64 KiB and comments at 16 KiB, with truncation marked.
- An older version never replaces a newer one.

**Reconciliation (INC-001).** On a schedule, each configured repository's branch heads and recently
updated pull requests are compared with the catalogue. Differences are enqueued at backfill priority,
which catches lost webhooks.
- **Permissions too (BP-24).** Each reconciliation also re-reads the repository's permissions, and
  every other mirrored repository gets an *access* item. This bounds how long a lost permission
  event can go unnoticed.

**Operations (BP-25).**
- A paused repository's index and overlay work waits, so its refs fall behind visibly.
- A commit whose work fails every attempt is recorded as poison and skipped.
- Canaries run after each `HEAD` publish.
- A watcher checks freshness and samples files for the audit.
See `docs/operations.md`.

**Fleet (BP-26).**
- A bulk change (thousands of files, or a large share of the tree) is indexed lexical layer first, with
  progress recorded as `bulk:<commit>`.
- Each `HEAD` publish updates the package catalogue from manifests, tags and registry metadata.
- Under backpressure, backfill-priority work waits; permission changes and deletions never do.
- Index work draws from the tenant's indexing quota.
- A pull request's overlay pre-warms query nodes.
See `docs/fleet.md`.

**Permissions and deletion (BP-24).** *Access* re-reads who may read a repository and mirrors it;
*forget* deletes everything derived from a repository. See `docs/access-control.md`.

**Secret findings (SEC-035).** Secrets in files that are new in a published generation are reported
to the configured notifier: repository, commit, path, line and rule, never the value. The default
notifier writes structured log lines (`cerag::secrets`).

**Not yet staged separately.** Classification, parsing, linking and the lexical layer run as one
*index* step: the existing ingest builds them together and publishes as soon as they are ready. The
embedding layer attaches as a later generation of the same commit (INC-005). BP-46 adds local
precise attachment. Server scheduling for the precise layer remains open.

## The `issues` tool (tools contract 1.6.0, full profile)

**Search.** `issues {query, kind, state, label, author, limit}` searches titles, descriptions,
comments and reviews:
- SQLite FTS5 locally, Postgres `tsvector` on servers;
- every word is required, and operators in user text are inert.

**Read.** `issues {number}` returns one pull request or issue in full. Each entry (description,
review, comment) is its own item with its own trust label.

**Citations.** `issue:<repo>#<n>`, or `pr:<repo>#<n>/<entry>/<id>` for an entry.

**Local mode.** `cerag issues sync --from github.com/acme/shop` fills the local index. The token comes
from `GITHUB_TOKEN` or `GITLAB_TOKEN`.

## Running it

`cerag server run --config FILE` runs the gateway, the router, the workers and reconciliation. The
configuration file is described in `docs/server-storage.md`. This phase adds:
- `[pipeline]`: `nats`, `listen`, `mirrors`, `repos`, `reconcile_secs`, `all_branches`,
  `max_overlays`, `coalesce_ms`;
- `[[connector]]`: secrets by environment variable name.

The Helm chart's `pipeline` values deploy it as one replica holding the mirrors. The compose file
starts NATS with JetStream for development.

## Measurements and evidence

| Claim | Evidence |
|---|---|
| A push webhook through the gateway publishes the new head | `tests/pipeline.rs` `a_push_webhook_indexes_the_new_head` |
| A built webhook stream (GitHub's payload shapes; none recorded from a live host): duplicates dropped, reordered pushes never publish an older head, a lost webhook caught by reconciliation, and a second reconciliation finds nothing | `duplicates_reordering_and_gaps_are_harmless` |
| Two pushes within the window index once, the newest | `pushes_within_the_window_coalesce_to_the_newest` |
| An overlay over the merge base, moved on update, removed on close; the cap evicts the least recently updated | `pull_request_overlays_follow_the_pull_request`, `live_overlays_are_capped_least_recently_updated_first` |
| Artefacts: per-entry trust, truncation marked, search, no rollback by stale versions | `issues_and_comments_become_labelled_artefacts`; catalogue conformance on SQLite and Postgres |
| Secret findings reported without values | `secrets_in_new_files_are_reported_without_their_values` |
| ETags, `Link` paging, waiting out a rate limit, rescheduling past the cap | `conditional_requests_paging_and_rate_limits` |
| App tokens: RS256 verified with the public key, exchanged once and cached | `github_app_tokens_are_signed_exchanged_and_cached` |
| GitLab: branches, merge requests with diffs, approvals and anchored notes, issues, membership-derived trust | `tests/gitlab.rs` (canned answers shaped like GitLab's) |
| The bus contract holds on both implementations | `bus::conformance` (in process); `tests/bus.rs` on NATS 2.11 with JetStream |
| `issues` labels and caps its output | `crates/cerag-tools/tests/issues_tool.rs`; the contract suite |
| Freshness, webhook to queryable, for 500-file commits on a synthetic 2,000-file repository (2-second coalescing window included): JetStream, Postgres and encrypted MinIO over TLS p50 12.0 s, p95 12.6 s; in process p50 2.3 s, p95 2.3 s (10 commits each; targets 15 s and 60 s). Pull-request overlays p95 4.0 s and 2.3 s (target 2 minutes) | `tests/freshness.rs` (release build; the server-stack run needs the compose services) |

The first server-stack run found a quadratic cost in BP-22's segment cache: it walked its whole directory
after every write, so a round took minutes. The cache now keeps its size in memory and scans only when
it passes its limit.

Pilot repositories (D12) are the real measure; the figures above are local and synthetic.
