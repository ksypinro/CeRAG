# Server storage: catalogue on Postgres, segments in object storage (BP-22)

The same index as in local mode (`docs/storage.md`), run as shared, durable services: the generation
catalogue on Postgres, segments in S3-compatible object storage behind a verified local cache, and
every tenant's data encrypted with its own key.

Code:
- `crates/cerag-catalog/src/store.rs`: the interface and the conformance suite.
- `crates/cerag-server`: Postgres, S3, cache, encryption, TLS, the server configuration.
- `crates/cerag-cli/src/server_cmd.rs`: `cerag server migrate|gc|keys`.
- `crates/cerag-mcp`: MCP over Streamable HTTP (`cerag mcp --http`).
- `deploy/`: compose file, development certificates, the point-in-time recovery drill, Helm chart.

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

**One schema per tenant (BP-24, SEC-023).** Each tenant's tables live in a schema of their own
(`cerag_t_<id>`). Every connection's `search_path` names only that schema, so a tenant is chosen by
its namespace, not by a filter. Migration 3 adds mirrored permissions, break-glass grants and the
append-only audit log. Catalogues created before BP-24 live in `public` and are not moved: re-index
into the tenant's schema.
Migration 4 adds repository settings (BP-25); migration 5 adds the package catalogue (BP-26,
`docs/fleet.md`).

`cerag catalog migrate URL TENANT` (or `cerag server migrate --config FILE`) creates the tenant's
schema and applies migrations in order, under an advisory lock. The Helm chart runs it as a
pre-install and pre-upgrade hook.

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

## The server configuration and jobs

One TOML file per tenant (`cerag_server::config`) names the catalogue, the bucket, the cache and the
keys. Secrets are never in it: the Postgres password and the object-storage keys come from environment
variables it names, which the Helm chart sets from Kubernetes Secrets. A file with `password=` in the
connection string is refused.

| Command | What it does |
|---|---|
| `cerag server run --config FILE` | The event pipeline (BP-23, `docs/pipeline.md`): gateway, workers, reconciliation, permission mirroring |
| `cerag server admin status\|pause\|resume\|reindex\|rollback\|canary\|audit\|migrate --config FILE` | Operate the index: watermarks, pause, rollback by version, canaries, the audit sampler, side-by-side migrations (BP-25, `docs/operations.md`) |
| `cerag server audit verify\|export --config FILE` | Check the audit log's hash chain, or export it as JSON Lines (BP-24) |
| `cerag server delete repo NAME\|tenant --config FILE --yes` | Delete everything derived from a repository or a tenant, with a report (BP-24) |
| `cerag server break-glass grant\|list\|revoke --config FILE` | Time-limited, audited operator access to content (BP-24) |
| `cerag mcp --http ADDR --config FILE --serve NAME=PATH…` | MCP over HTTP as an OAuth resource server (BP-24, `docs/access-control.md`) |
| `cerag server migrate --config FILE` | The catalogue's schema migrations (Helm pre-install and pre-upgrade hook) |
| `cerag server gc --config FILE` | Retention and garbage collection over Postgres and object storage (Helm CronJob, one run at a time) |
| `cerag server keys status --config FILE` | The tenant's data keys and how many objects each seals |
| `cerag server keys rotate --config FILE` | A new current data key |
| `cerag server keys reencrypt --config FILE` | Re-encrypts older segments, then retires keys nothing uses |
| `cerag server keys rewrap --config FILE --to KEK` | Re-wraps the data keys under a new KEK and records it in the catalogue |

Every command checks that the configuration names the KEK the catalogue records for the tenant, so a
configuration left behind after a re-wrap fails with a clear message rather than a decryption error.

## Transport security (SEC-061 in transit)

One rustls client configuration (ring provider) serves both connections. Certificates are checked by
the platform verifier (the operating system's trust store), plus an optional private authority from a
PEM file.
- **Object storage.** `https://` endpoints use TLS. Plain `http://` is refused unless the host is this
  machine, or the configuration sets `allow_plaintext` (TLS terminated by a service mesh). An untrusted
  certificate fails before any request is sent.
- **Postgres.** To any host but this machine, TLS is required: `sslmode=disable` is refused and
  `prefer` becomes `require`. The certificate is always verified (like libpq's `verify-full`).
  libpq's `sslrootcert` names a private authority.
- **Development.** `deploy/compose/dev-certs.sh` makes a certificate authority and a server
  certificate; with them in `deploy/compose/certs/`, the compose Postgres and MinIO serve TLS.

## MCP over HTTP (server mode, TOOL-040)

`cerag mcp --http 127.0.0.1:PORT` serves the same tools over Streamable HTTP at `/mcp`, with `/healthz`
for probes:
- **Stateless.** No sessions (TOOL-041): each request carries its protocol version and stands alone.
- **Hardened.** The Host header is checked against the bound address (DNS rebinding), browser
  origins are refused, and request bodies are capped at 1 MiB.
- **Authenticated (BP-24).** With `--config FILE` and an `[auth]` section, it is an OAuth 2.1
  resource server: every request needs a bearer token, calls see only what their caller may read,
  and every call is audited. Without it, only loopback addresses are served. See
  `docs/access-control.md`.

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

**Where wrapped keys live.** In the bucket, at `tenants/<tenant>/keys/data-key`, beside the segments
they seal, so every node shares them. A local directory is available for development.

**Rotation.** A tenant's data keys form a ring. The first key is current and seals new segments.
Older keys still open what they sealed, chosen by the key ID each object carries.
- **KEK rotation** (`rewrap`) re-wraps the ring under a new KEK. Segments do not change, and the old
  KEK no longer opens the ring.
- **Data-key rotation** (`rotate`) adds a new current key.
- **Re-encryption** (`reencrypt`) rewrites segments under older keys with the current one. It
  replaces each object in place, one PUT in object storage. Content-addressed writes are otherwise
  never overwritten, so this is the one place an object's bytes change, and only its ciphertext does.
- **Retirement** then drops older keys that no object uses.

## Backup and restore (INC-064, NFR-032)

**Catalogue.** `cerag catalog backup FILE` writes a portable dump: generations, ref pointers, history,
observations and pins. `cerag catalog restore FILE` loads one into an empty catalogue, in one
transaction. The dump format is the same for both backends, so a SQLite catalogue restores into
Postgres and back.

**Postgres point-in-time recovery** comes from WAL archiving: the compose file archives at most every
60 seconds, within the 5-minute recovery point. `deploy/compose/pitr-drill.sh` rehearses it:
1. Take a base backup.
2. Write a row, note the time, and write a second row.
3. Archive the WAL.
4. Restore the base backup into a fresh container and replay the archive to the noted time.
5. Check that the first row came back and the second did not.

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
| Both backends pass one conformance suite: publish, conflicts, rollback by ref and extractor, retention, 8 concurrent publishers × 25 rounds, backup and restore | `crates/cerag-catalog/tests/store_conformance.rs` (SQLite); `crates/cerag-server/tests/pg_conformance.rs` (Postgres 17 over TLS, in CI since this phase: the `server-storage` job) |
| On Postgres: tenants are isolated (the same generation in two tenants is two rows); a dump restores from Postgres into SQLite and back; migrations are idempotent and safe to run at once; a repository is indexed into encrypted object storage, rolled back and garbage-collected | `pg_conformance.rs` |
| Rollback on Postgres is a pointer move: 5 to 30 ms measured, against the one-second target | `pg_conformance.rs` (printed timings) |
| Against MinIO over TLS (release 2025-04-22): signed requests, 1,205 objects listed across MinIO's 1,000-key pages, the indexing path end to end with the Postgres catalogue; an untrusted certificate is refused | `pg_conformance.rs` `minio_round_trip`, `pg_index_into_object_storage` with `CERAG_TEST_S3` (run locally; MinIO is not in CI) |
| Postgres connections use TLS and verify the certificate; without the authority the connection fails; plaintext to a remote host is refused | `pg_conformance.rs` `pg_connections_use_verified_tls`; `pg` unit tests |
| Object storage over TLS, an untrusted certificate fails before any request, plain HTTP to a remote host is refused | `object_store.rs` `object_storage_over_tls` (an in-process HTTPS server) |
| WAL archiving and point-in-time recovery work: the drill restores to a target time between two writes (2 seconds to recover) | `deploy/compose/pitr-drill.sh`, run locally and in CI |
| KEK and data-key rotation keep every segment readable; re-encryption moves objects to the current key in object storage, through the cache; retired rings read from a cold cache | `crypt` unit tests; `object_store.rs` `keys_rotate_over_object_storage` |
| `cerag server migrate`, `gc` and `keys status|rotate|reencrypt|rewrap` work against Postgres and MinIO over TLS; a stale KEK in the configuration is reported | Run by hand against the compose services |
| MCP over Streamable HTTP: tools listed and called without a session, a foreign Host header refused, non-loopback binding refused | `crates/cerag-mcp/tests/http.rs`; `cerag mcp --http` run by hand |
| SigV4 matches the AWS test vector; dates and encoding | `cerag-server` `s3` unit tests |
| Every request to object storage is signed correctly; segments round-trip; listings page; another tenant's prefix is separate; nothing is stored in plaintext | `object_store.rs` `segments_round_trip_through_object_storage` (an in-process S3 server that verifies each signature) |
| An index is built into encrypted object storage, backed up, restored into a fresh environment, and rolled back in under a second | `object_store.rs` `an_index_is_built_into_object_storage_and_restored_into_a_fresh_environment` |
| Requests in flight keep their generation | `object_store.rs` `requests_in_flight_keep_their_generation` |
| Garbage collection sweeps object storage and keeps what HEAD needs | `object_store.rs` `garbage_collection_sweeps_object_storage` |
| Encryption binds ciphertext to tenant and key; wrapped keys need their KEK; KEK files are owner-only | `cerag-server` `crypt` unit tests |
| The cache serves hits, refetches damaged entries, stays within its limit | `cerag-server` `cache` unit tests |
| CLI backup and restore into a fresh home; a second restore is refused | Run by hand on this repository's index; `cerag catalog backup`, `cerag catalog restore` |

## Not done in this phase

- **MinIO is not in CI.** `minio/minio` is no longer published on Docker Hub for new pulls; the MinIO
  runs used a release already on the development machine. CI covers object storage with the
  in-process server, over HTTP and HTTPS.
- **The Helm chart has not been rendered** (no Helm binary on the development machine).
- **Query nodes** serve tools from Git working trees and the local index; serving from server storage
  needs Git mirrors, which BP-23's fetch stage maintains. They come after it.
- **MCP over HTTP** serves non-loopback addresses only with `[auth]` (BP-24).
- **Hosted pieces are post-development (Section 1.5):**
  - staging serving the pilot repositories from object storage, the exit criterion;
  - managed Postgres with point-in-time recovery;
  - a hosted KMS;
  - Terraform.
- **Later phases:**
  - index workers (BP-23);
  - customer-managed keys (P2);
  - overlay rows in the Postgres catalogue (the table exists; overlays are published as generations
    under overlay refs, as in local mode).
