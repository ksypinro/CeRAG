//! Server storage (BP-22) and the event pipeline (BP-23): the generation catalogue on Postgres, segments in object storage with a
//! local cache and per-tenant encryption, and backup and restore.
//!
//! - [`pg`]: the Postgres catalogue, one interface with the local SQLite catalogue
//!   ([`cerag_catalog::CatalogStore`]).
//! - [`s3`]: segments in S3-compatible object storage (SigV4).
//! - [`cache`]: a verified local cache in front of object storage.
//! - [`crypt`]: per-tenant encryption at rest, with data keys wrapped by a KMS key.
//! - [`tls`]: TLS for connections to object storage and Postgres.
//! - [`config`]: one tenant's server configuration (catalogue, object storage, cache, keys).
//! - [`bus`], [`jetstream`]: the event bus, in process and on NATS JetStream (BP-23).
//! - [`gateway`]: the webhook gateway (BP-23).
//! - [`pipeline`]: the event pipeline: routing, fetch, index, pull-request overlays, artefacts,
//!   reconciliation (BP-23).
//!
//! - [`governance`]: deletion reports, tenant deletion and retention (BP-24).
//! - [`ops`]: freshness, canaries, poison inputs, pause and quotas (BP-25).
//! - [`fleet`]: sharding and fan-out, the cold tier and hot sets, federation across repositories,
//!   backpressure, quotas, bulk changes, residency and the capacity model (BP-26).
//! - [`showback`]: storage attribution per repository (BP-27).
//!
//! Permissions are mirrored by the pipeline into the catalogue ([`cerag_authz::AuthzStore`] on
//! [`pg::PgCatalog`]), which also holds the audit log (BP-24). Query nodes serving from server
//! storage are [`fleet::node`] (BP-26); the admin API is the CLI (BP-25).

pub mod background;
pub mod bus;
pub mod cache;
pub mod compliance;
pub mod config;
pub mod crypt;
pub mod fleet;
pub mod gateway;
pub mod governance;
pub mod hybrid;
pub mod jetstream;
pub mod ops;
pub mod paths;
pub mod pg;
pub mod pgvector;
pub mod pipeline;
pub mod resource;
pub mod s3;
pub mod showback;
pub mod tls;
