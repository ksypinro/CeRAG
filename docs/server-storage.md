# Server storage: catalogue on Postgres, segments in object storage (BP-22)

The same index as in local mode (`docs/storage.md`), run as shared, durable services: the generation
catalogue on Postgres, segments in S3-compatible object storage behind a verified local cache, and
every tenant's data encrypted with its own key.

Code:
- `crates/cerag-catalog/src/store.rs`: the interface and the conformance suite.
- `crates/cerag-server`: Postgres, S3, cache, encryption.
- `deploy/`: compose file and Helm chart.

## One catalogue interface, two backends

`CatalogStore` is what publishing, rollback, retention and the tools need. Two backends implement it:
the SQLite `Catalog` (local mode) and `PgCatalog` (servers). Indexing (`ingest_into`) and garbage
collection (`gc::collect`) take either, and both backends run one conformance suite:
- publish and resolve, compare-and-swap conflicts, idempotence and history;
- rollback, to the previous generation, to a named one, and by extractor;
- retention and pins;
- concurrent publishers;
- backup and restore.

**Publishing (INC-060).** The generation is inserted and the ref moved in one transaction. The ref row is
locked (`FOR UPDATE` on Postgres, an immediate transaction on SQLite), its version compared with the
caller's, and updated `WHERE version = $expected`. A lost race returns `Conflict`, and the caller
retries from the new head. When the other writer published the same generation, the race is adopted:
generation IDs are content hashes.

**Rollback (INC-061)** is the same pointer move. Three scopes:
- one ref: `cerag rollback --ref HEAD`;
- every ref of a repository or of the whole catalogue whose generation a given extractor built:
  `cerag rollback --extractor EXTRACTOR [--scope repo|all]`;
- a tenant, by running the latter against that tenant's catalogue.

**Retention (INC-062)** keeps:
- every ref's current generation;
- the last N of each ref's history;
- pinned generations (open pull requests, active runs, attestations).

Garbage collection marks what those generations reference, then sweeps the rest after a grace period.

**In-flight requests (INC-032)** pin the generation record they started with. Generations are immutable
and their segments outlive the grace period, so publishing never changes a request in flight.

### The Postgres schema

The schema follows the plan, with three changes:
- **Composite keys.** Generations, ref pointers and pins are keyed by (repository, generation).
  Generation IDs are content hashes that include the repository name, so two tenants indexing the
  same repository would otherwise collide. Every query is scoped to the catalogue's tenant.
- **`catalog_name`.** Repositories keep the catalogue's own name next to host, owner and name.
- **History and versions.** `ref_pointer.version` is the compare-and-swap token, and `ref_history`
  records every move for rollback.

`cerag catalog migrate URL` applies migrations in order, under an advisory lock. The Helm chart runs it
as a pre-install and pre-upgrade hook.

## Segments in object storage

Objects live under `tenants/<tenant>/segments/<hh>/<key>`. The S3 client signs every request with AWS
Signature Version 4, and its signer matches AWS's published test vector. It pages listings with
ListObjectsV2 continuation tokens.

**Layers.** A tenant's store is three layers, each a `SegmentStore`:

```
EncryptedStore  (ChaCha20-Poly1305 under the tenant's data key)
  CachedStore   (local NVMe: BLAKE3-checked entries, LRU eviction to a size limit)
    S3Store     (tenants/<tenant>/segments/...)
```

**Caching.** A damaged cache entry is dropped and read again from the origin. Encryption sits above the
cache, so query nodes cache ciphertext.

## Encryption at rest (SEC-061)

**Keys.**
- Each tenant has a 256-bit data key. It is stored only wrapped, under a key-encryption key that a KMS
  holds, named by the tenant's `kms_key_ref`.
- `LocalKms` keeps key-encryption keys in owner-only files, for development and tests. A hosted KMS
  implements the same `Kms` trait.

**Segments** are sealed with ChaCha20-Poly1305:
- under a random 96-bit nonce;
- with the tenant and the object key as associated data;
- so a ciphertext copied to another key or another tenant fails to open, as does a flipped byte.

## Backup and restore (INC-064, NFR-032)

**Catalogue.** `cerag catalog backup FILE` writes a portable dump: generations, ref pointers, history,
observations and pins. `cerag catalog restore FILE` loads one into an empty catalogue, in one
transaction. The dump format is the same for both backends, so a SQLite catalogue restores into
Postgres and back.

**Postgres point-in-time recovery** comes from WAL archiving: the compose file archives at most every
60 seconds, within the 5-minute recovery point.

**Segments** are not copied. Object storage is the durable, versioned layer, and any index can be
rebuilt from Git.

**The restore drill** (`crates/cerag-server/tests/object_store.rs`):
1. Index a repository into encrypted object storage, with a SQLite catalogue.
2. Back the catalogue up.
3. Drop everything local.
4. Restore into a fresh catalogue with an empty cache.
5. Check that the restored environment serves the same files from object storage.
6. Roll back (under 1 second), and index again from the restored state.

## Measurements and evidence

| Claim | Evidence |
|---|---|
| Both backends pass one conformance suite: publish, conflicts, rollback by ref and extractor, retention, 8 concurrent publishers × 25 rounds, backup and restore | `crates/cerag-catalog/tests/store_conformance.rs` (SQLite, runs in CI); `crates/cerag-server/tests/pg_conformance.rs` (Postgres 17 in the compose container: 9 tests pass, three runs in parallel; with `CERAG_TEST_POSTGRES`) |
| On Postgres: tenants are isolated (the same generation in two tenants is two rows); a dump restores from Postgres into SQLite and back; migrations are idempotent and safe to run at once; a repository is indexed into encrypted object storage, rolled back and garbage-collected | `pg_conformance.rs` |
| Rollback on Postgres is a pointer move: 5 to 30 ms measured, against the one-second target | `pg_conformance.rs` (printed timings) |
| WAL archiving works in the compose deployment | Checked by hand: `pg_switch_wal()` archives segments to `/wal-archive` (`pg_stat_archiver`) |
| SigV4 matches the AWS test vector; dates and encoding | `cerag-server` `s3` unit tests |
| Every request to object storage is signed correctly; segments round-trip; listings page; another tenant's prefix is separate; nothing is stored in plaintext | `object_store.rs` `segments_round_trip_through_object_storage` (an in-process S3 server that verifies each signature) |
| An index is built into encrypted object storage, backed up, restored into a fresh environment, and rolled back in under a second | `object_store.rs` `an_index_is_built_into_object_storage_and_restored_into_a_fresh_environment` |
| Requests in flight keep their generation | `object_store.rs` `requests_in_flight_keep_their_generation` |
| Garbage collection sweeps object storage and keeps what HEAD needs | `object_store.rs` `garbage_collection_sweeps_object_storage` |
| Encryption binds ciphertext to tenant and key; wrapped keys need their KEK; KEK files are owner-only | `cerag-server` `crypt` unit tests |
| The cache serves hits, refetches damaged entries, stays within its limit | `cerag-server` `cache` unit tests |
| CLI backup and restore into a fresh home; a second restore is refused | Run by hand on this repository's index; `cerag catalog backup`, `cerag catalog restore` |

## Not done in this phase

- **MinIO is not exercised.** The MinIO round trip is written but has not run against a live service:
  `minio/minio` is no longer on Docker Hub. The object-storage path is tested against an in-process S3
  server that verifies every request's signature. The Postgres suite runs against the compose
  container.
- **Point-in-time recovery is not drilled.** WAL archiving works, but no base-backup-and-replay drill
  has been run. The restore drill uses the logical dump.
- **TLS (SEC-061 in transit).** The object-storage client speaks plain HTTP: no TLS stack is linked yet.
  Postgres connections use `NoTls`.
- **Hosted pieces are post-development (Section 1.5):**
  - staging serving the pilot repositories from object storage, the exit criterion;
  - managed Postgres with point-in-time recovery;
  - a hosted KMS;
  - Terraform.
- **Later phases:**
  - query nodes, index workers and the scheduled garbage-collection job (BP-23 and later);
  - key rotation, and customer-managed keys (P2);
  - overlay rows in the Postgres catalogue (the table exists; overlays are published as generations
    under overlay refs, as in local mode).
