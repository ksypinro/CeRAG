# Fleet scale, federation and cold tier (BP-26)

Serve thousands of repositories and very large monorepos affordably, answer questions across
repositories, and keep one tenant from slowing another.

Code:
- `crates/cerag-server/src/fleet/`:
  - `shard.rs`: units and their placement;
  - `node.rs`: query nodes, in process or over HTTP;
  - `fanout.rs`: federated search, reverse lookup and cross-repository resolution;
  - `cold.rs`: the cold tier;
  - `hotset.rs`: hot sets;
  - `quota.rs`, `pressure.rs`, `bulk.rs`, `residency.rs`, `capacity.rs`.
- `crates/cerag-catalog/src/packages.rs`: the package catalogue.
- `crates/cerag-catalog/src/ingest.rs`: `ingest_lexical_first`, the first step of a bulk change.
- `crates/cerag-cli/src/fleet_cmd.rs`: `cerag server node` and `cerag server fleet`.

## Sharding and fan-out (INC-043, NFR-033)

**Units.** A generation's lexical layer is already split by path range: shards of up to 8,192 files
each, in path order. One shard is one unit.
- A repository with one shard is placed whole, so one node answers for it.
- A larger repository's shards are placed one by one, spreading a monorepo over the fleet.

**Placement** is rendezvous hashing:
- each node scores a unit by `BLAKE3(node, key)`;
- the `replicas` highest-scoring nodes own the unit, the first being the primary;
- adding a node moves only the units it now wins (about 1/n of them).

Query nodes are stateless. Generation records and decoded shards are caches, and the disk is the
cold tier's cache, so any node can answer for any unit; placement only decides which are asked first.

**A federated query:**
1. **Scope.** The declared repositories, or every repository the caller may read when it asks for that
   explicitly (`FleetScope::Readable`). Either way the scope is intersected with the caller's read scope.
   A named repository the caller may not read is dropped exactly like one that does not exist
   (CON-013, INC-045).
2. **Units.** Each repository's `HEAD` generation and its shards.
3. **Fan-out.** Each unit goes to its primary node, and to a replica if the primary fails. Calls run in
   parallel under one deadline (2 seconds by default).
4. **Merge.** A global top k by score. When the deadline passes first, what arrived is returned,
   flagged `partial`, with the shards that did not answer (`repo#index/of`) and those whose every
   owner failed.

**Access in every shard.** A node resolves the caller's read scope itself, from the tenant's mirrored
permissions, before reading anything (RET-044, SEC-022). It also checks that the unit really is a
shard of the repository it names. Without a caller, a node with permissions configured serves
nothing. Calls between nodes carry an HMAC-SHA256 over the time and body, under a shared key of at
least 32 bytes; calls more than 60 seconds old are refused.

## Path tiering for class XL (NFR-020, BP-55)

A class XL repository (up to 10 million files) has over a thousand units. A query that asked them all
would load every shard into memory and miss its objectives, so XL repositories are tiered by path
(`crates/cerag-server/src/fleet/tier.rs`).
- **Tier map.** Each unit's first and last path, read once per generation from its shard
  (`TierMap::build`). Units are path ranges, so a directory maps to a contiguous run of units.
- **Hot units** are those holding configured hot prefixes (`TierOptions::hot_paths`, for example the
  services a team works on), then those holding the files queries returned most recently (the hot
  set, decaying with a one-hour half-life). They are capped at `hot_units` (128 by default).
  Without configuration or heat, the first `hot_units` units are hot.
- **Searches** without a path scope go to the hot units only. The answer counts the units left out
  (`FleetResult::cold`), so a caller knows the search was not exhaustive.
- **Cold paths.** `Federation::search_under(q, Some("dir/"))` searches the units that cover `dir/`,
  hot or cold. They load on demand through the cold tier, and each shard filters to the prefix.
- **Threshold.** Repositories with fewer than `min_units` units (256 by default, about 2 million
  files) are not tiered: every unit is searched.

`Federation::tiering` is set in code, as the federation itself is; the federation is not yet
built from the server configuration.

## The package catalogue and federation (INC-040 to INC-042, INC-044, GRA-074)

The catalogue maps (ecosystem, name, version) to the repository and commit that produced it. It is
stored in the catalogue's `package` table (SQLite schema 4, Postgres migration 5), and there are three
sources:

| Source | What | When |
|---|---|---|
| Manifests | Projects of kind `package` or `module` in the generation's project graph (Cargo, npm, PyPI, Go, Maven, NuGet, Conan) | After each `HEAD` publish, by the pipeline |
| Release tags | `v1.2.3` (the root Go module, or a repository's only package), `sub/v1.2.3` (a nested Go module), `name@1.2.3`, `name-v1.2.3`, `name/v1.2.3` | Same, from the mirror's tags |
| Registry metadata | JSON lines of `{ecosystem, name, version, repo, commit or tag, root}` in `[fleet] registry_file` | Same |

Names are normalised the way each ecosystem compares them (PyPI folds case and `-_.`; Cargo folds `-`
and `_`).

**Version skew (INC-042).** A version resolves to the generation indexed at its commit. When that
version is not indexed, the nearest indexed version is used, preferring the same major line and then
the older of two equally near versions, and the difference is reported as `skew: {wanted, used}`.

**Reverse lookup (INC-044), `Federation::usages`.** Who uses a package, over the default-branch
generations of the repositories in scope that the caller may read:
- each repository's link table reports the manifests and lockfiles that declare the package (with the
  declared requirement or the locked version), and the files that import it, with line numbers;
- with a symbol, imports are narrowed to files that use that identifier;
- consumers on another version than the producer's newest indexed one are listed as skewed.

**Cross-repository resolution (INC-041, GRA-074), `Federation::resolve_reference`.** From a consumer
repository, a package and a symbol:
1. the consumer's declared version;
2. the producer's generation for that version (or the nearest, flagged);
3. the symbol's definitions there, under the package's root.

Every result names its repository and commit. The symbol's package-scoped identity follows GRA-004:
`<manager> <name> <version> <path>/<qualified name>`.

## The cold tier and hot sets (INC-080, INC-081, INC-090, NFR-093)

Each (tenant, repository) has a namespace on the node's local disk: a verified cache of that
repository's segments over the tenant's object storage. There are three levels:

| Level | Holds | Bounded by |
|---|---|---|
| Memory | Decoded shards and link tables | `memory_bytes`; least recently used first, cold repositories before hot ones |
| Disk (NVMe) | Sealed segments, per namespace | `namespace_bytes` each; `disk_bytes` overall, whole namespaces evicted, cold before hot |
| Object storage | Everything | — |

- **Encryption.** It sits above the disk cache, so cached segments stay encrypted at rest.
- **Objectives.** Nodes record cold calls (any read from object storage) and warm calls in separate
  latency histograms (NFR-093).
- **Object storage layout.** Objects themselves stay under `tenants/<tenant>/segments/`. They are
  content-addressed and shared between a tenant's repositories, so the per-repository namespace is the
  cache's, not the bucket's.

**Hot sets.** Each tenant tracks the repositories, projects, files and symbols its queries touch.
- **Scoring.** A score decays with a one-hour half-life, so it reflects both recency and frequency.
- **Effect.** Hot repositories are evicted last.
- **Pre-warming.** Pre-warming loads a generation's shards and link table onto disk, and into memory
  when asked. Three events trigger it:
  - a pull request's overlay is built (the pipeline's `with_prewarm` hook);
  - an agent run starts;
  - a branch is checked out (`Federation::prewarm`, `Warm::RunStarted`, `Warm::Checkout`).

## Backpressure, quotas and bulk changes (INC-082 to INC-084, NFR-021)

**Backpressure.** The level is computed from the work queue's depth (from the bus) and the worst
default-branch lag (from the freshness watcher), at most once a second. It falls only below 80% of
a level's thresholds.

| Level | Above (depth, lag) | Effect |
|---|---|---|
| 1 | 2,000 items or 2 minutes | Backfill priority waits (reconciliation, re-indexing), except permission changes and deletions |
| 2 | 5,000 or 5 minutes | Precise indexing waits |
| 3 | 10,000 or 10 minutes | Embeddings wait |

Lexical freshness is never shed. Levels 2 and 3 are the policy for the precise-indexing and embedding
stages (BP-45, BP-29); the pipeline has no such stages yet. A level change is logged to
`cerag::alerts`.

**Quotas.** Each query draws a token from the user's bucket and from the tenant's (defaults: 1,200 and
60,000 per minute). Index work draws from the tenant's indexing bucket (6,000 per minute) and waits
when it is empty. Agent runs hold one of the tenant's run slots (100) while they run. A refusal says
which quota was exceeded and when to retry.

**Bulk changes.** A new commit is bulk when, against the indexed tree:
- 5,000 or more files changed (a move counts once); or
- at least 30% of the tree changed, with at least 500 files.

It is classified as a mass rename, a vendoring drop (`vendor/`, `third_party/`, `node_modules/`, …), a
repository merge or a mass edit. It is then indexed in two steps:
1. **Lexical layer first.** The generation is published with the lexical layer ready and the graph
   pending. Searches see the new tree.
2. **Complete.** The graph is linked and the complete generation published, reusing the lexical shards.

Progress (kind, counts, phase, times) is recorded as `bulk:<commit>` in the repository's settings.

## Residency (SEC-062)

`[residency]` names the deployment's region and the catalogue's region, and records each provider's
processing region. The configuration is refused when the tenant, object storage, the catalogue, a query
node or a provider is declared in another region. The check is on what the operator declares; the
deployment tooling (Helm values per region) keeps those declarations true.

## Capacity model (NFR-003, NFR-020 to NFR-023)

`cerag server fleet capacity` plans query nodes. The node count is the largest of four needs:
- **throughput**: twice the peak query rate at 60% of a node's measured rate;
- **memory**: the hot set's decoded shards, replicated;
- **disk**: the warm set's segments, replicated;
- **replication**: at least as many nodes as replicas.

The output also gives object storage and the memory and disk used per node.

## Configuration

```toml
[fleet]
node = "q-1"                  # this process's node (cerag server node)
listen = "0.0.0.0:7443"
key_env = "CERAG_NODE_KEY"    # shared key, at least 32 bytes
replicas = 2
deadline_ms = 2000
registry_file = "/etc/cerag/registry.jsonl"

[[fleet.nodes]]
name = "q-1"
url = "https://q-1.cerag.internal:7443"
region = "eu-west-1"

[fleet.cold]
dir = "/nvme/cerag/cold"
disk_bytes = 1099511627776
memory_bytes = 34359738368

[fleet.quotas]
user_queries_per_min = 1200
runs_per_tenant = 100

[fleet.backpressure]
shed_backfill = [2000, 120]   # queue depth, lag seconds

[fleet.bulk]
min_files = 5000

[residency]
region = "eu-west-1"
catalog_region = "eu-west-1"
[[residency.providers]]
name = "self-hosted"
region = "eu-west-1"
```

## Commands

| Task | Command |
|---|---|
| Serve a query node | `cerag server node --config FILE` |
| Units per node (primary, replica) | `cerag server fleet status --config FILE` |
| Rebuild the package catalogue | `cerag server fleet packages sync --config FILE [--repo NAME]...` |
| A package's records and resolution | `cerag server fleet packages find ECOSYSTEM NAME --config FILE [--version V]` |
| Plan capacity | `cerag server fleet capacity --repos N --files N --qps Q ...` |

## Evidence

| Claim | Evidence |
|---|---|
| **NFR-003:** one node sustains 200 mixed queries per second (twice a 100-per-second peak) over a synthetic fleet of 1,000 repositories for 20 s. All 4,000 were answered, none partial. p95 by kind: ranked in one repository 10.7 ms, ranked over 10 repositories 10.8 ms, symbol in one repository 17.5 ms, symbol over all 1,000 repositories 39 ms (objectives 300, 500 and 100 ms). Release build, open-loop load measured from each query's scheduled time | `crates/cerag-server/tests/fleet.rs` `load_one_node_twice_the_peak_over_1000_repositories` (ignored; run in release) |
| **Class L monorepo:** 1,000,000 files in 123 path-range shards over 8 nodes, 20 queries per second; p95 23 to 28 ms for every kind of query | `load_a_class_l_monorepo_across_nodes` (ignored; run in release) |
| **Class XL monorepo (BP-55):** 10,000,000 files in 1,221 path-range shards (0.77 GiB of objects on local disk), 8 nodes holding at most 384 MiB of decoded shards each. Tiering keeps 63 units hot (five configured modules). Open-loop load at 20 queries per second for 20 s: none partial. p95 by kind: ranked 22.5 ms; symbol 32.1 ms; ranked in a cold module 20.3 ms; symbol in a cold module 41.2 ms (objectives 300 and 100 ms). The first query into each of five untouched cold modules took 47 to 77 ms (objective 5 s). Build 41 s; peak resident memory 1.2 GiB. **Without tiering**, the same load answered partially at the 10 s deadline, and first cold queries took 5.3 to 7.2 s | `load_a_class_xl_monorepo_with_path_tiering` (ignored; run in release; `CERAG_XL_TIERING=off` for the comparison) |
| **Path tiering:** hot units by configured prefix; a cold path is reached on demand and only its units are searched; the tier map read from the shards equals the builder's | `path_tiering_searches_hot_units_and_reaches_cold_paths_on_demand`, unit tests in `fleet/tier.rs` |
| **Disk cache under concurrency:** threads reading the same uncached objects at once all succeed. The XL load found two writers sharing one temporary file name; each write now has its own, and a failed cache write no longer fails a read from the origin | `cache.rs` `threads_reading_the_same_uncached_objects_at_once_all_succeed` |
| **NFR-093:** a cold first query on a class S repository (10,000 files) is within 2 s at p95: 302 ms. Measured over 12 cold namespaces, debug build, object storage simulated at 40 ms to first byte and 10 ms per MiB. Warm p95 1.7 ms; each namespace was read from object storage once, and its disk answers after memory is cleared | `a_cold_first_query_on_a_class_s_repository_is_within_two_seconds` |
| **INC-044, INC-045:** fleet-wide reverse lookup covers the caller's readable repositories only. It holds for named repositories too, without a caller (nothing), with symbol narrowing, and when skewed consumers are reported | `reverse_lookup_covers_permitted_repositories_only` |
| **INC-043:** every node checks access itself; a forged plan or a mislabelled unit is refused as not found | `each_node_checks_access_itself` |
| **INC-041, INC-042, GRA-074:** a consumer's reference resolves at its version's generation, or at the nearest indexed version with the skew flagged. Results name repository and commit | `cross_repository_references_resolve_at_the_consumers_version`, `the_package_catalogue_records_manifests_and_tags` |
| **INC-043:** the fan-out is time-bounded and flags the shards that did not answer (a 3 s node against a 300 ms deadline: answered in under 1 s). A node that is down fails over to a replica with the same result | `fan_out_is_time_bounded_flags_partial_results_and_fails_over` |
| **Cold tier eviction:** cold namespaces are evicted before hot ones, least recently used first, within the disk budget | `namespaces_are_evicted_cold_first_and_prewarming_fills_them` |
| **Monorepo split:** a monorepo's shards spread over nodes and merge into one top k | `a_monorepo_is_split_across_nodes_and_merged_into_one_top_k` |
| **Pipeline:** bulk changes are indexed lexical layer first with progress; the package catalogue follows `HEAD`; backfill is shed while new commits are indexed; the indexing quota defers work; pull requests pre-warm | `crates/cerag-server/tests/fleet_pipeline.rs` |
| **Package catalogue on both backends:** records replace per source and are purged with the repository | `store_conformance.rs` `sqlite_package_catalogue`, `pg_conformance.rs` `pg_package_catalogue` |
| **Units of the fleet:** placement moves only about 1/n of units when a node is added; hot-set decay; quota and run caps; backpressure order and hysteresis; bulk classification; residency; capacity plan | unit tests in `crates/cerag-server/src/fleet/` |

Measured locally (one Apple-silicon development machine, all nodes in one process) on synthetic
repositories of three-line files. Hosted capacity, real repositories and real object storage are the
real measure.

**The class XL run reaches the file count, not the line count.** Its 10 million three-line files make
30 million lines, against class XL's billion. Shard size grows with text, so a real XL repository
has larger shards and more decoded bytes per unit. The measurement shows that tiering bounds what a
query touches; it does not show that a billion lines fit the same memory. The machine has 8 GB of
memory and the objects sat on local disk, not object storage.

**What the first load run taught.** Fanning out one call per shard made a fleet-wide symbol query
build its fuzzy automaton 1,000 times, and with it the run fell to 180 queries per second, with every
fleet-wide query cut off by the 2 s deadline. Now:
- a node receives one batch per query;
- the batch builds the symbol query once (`cerag_lexical::SymbolQuery`);
- the batch searches each repository's shards together;
- shard search runs on a bounded number of threads instead of one per shard.
