//! The fleet (BP-26): many repositories and very large ones, served affordably, across repositories,
//! fairly between tenants.
//!
//! - [`shard`]: units (lexical shards, already split by path range) and their placement on nodes.
//! - [`cold`]: the cold tier: per-repository namespaces on local disk over object storage, with decoded
//!   shards in memory.
//! - [`hotset`]: what each tenant uses, and the events that pre-warm it.
//! - [`node`]: query nodes, in process or over authenticated HTTP.
//! - [`fanout`]: federated search, reverse lookup and cross-repository resolution with deadlines and
//!   partial results.
//! - [`quota`]: per-tenant and per-user quotas and run caps.
//! - [`pressure`]: backpressure: what is shed under load, in order.
//! - [`bulk`]: bulk-change detection and jobs.
//! - [`residency`]: region pinning.
//! - [`capacity`]: the capacity model.
//!
//! The package catalogue itself is in [`cerag_catalog::packages`].

pub mod bulk;
pub mod capacity;
pub mod cold;
pub mod fanout;
pub mod hotset;
pub mod node;
pub mod pressure;
pub mod quota;
pub mod residency;
pub mod shard;
pub mod tier;
