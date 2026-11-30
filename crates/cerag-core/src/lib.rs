//! Shared identifiers, citations, trust classes, errors, configuration types and the feature-flag
//! registry.
//!
//! - [`flags`]: the feature-flag registry (BP-01).
//! - [`budget`]: task classes, budgets, autonomy levels and effective-context ceilings from the
//!   engineering contract (BP-02).
//! - [`config`]: the per-repository `.cerag.yaml` configuration, its validation and its schema
//!   (BP-02).
//! - [`trust`]: trust classes and labelled values with provenance (BP-03).
//!
//! Identifiers are added by their owning phases.

pub mod anchor;
pub mod budget;
pub mod ci;
pub mod config;
pub mod flags;
pub mod trust;
