//! Server storage (BP-22): the generation catalogue on Postgres, segments in object storage with a
//! local cache and per-tenant encryption, and backup and restore.
//!
//! - [`pg`]: the Postgres catalogue, one interface with the local SQLite catalogue
//!   ([`cerag_catalog::CatalogStore`]).
//! - [`s3`]: segments in S3-compatible object storage (SigV4).
//! - [`cache`]: a verified local cache in front of object storage.
//! - [`crypt`]: per-tenant encryption at rest, with data keys wrapped by a KMS key.
//! - [`tls`]: TLS for connections to object storage and Postgres.
//! - [`config`]: one tenant's server configuration (catalogue, object storage, cache, keys).
//!
//! Query nodes, pipeline workers and the admin API arrive with BP-23 to BP-27.

pub mod cache;
pub mod config;
pub mod crypt;
pub mod pg;
pub mod s3;
pub mod tls;
