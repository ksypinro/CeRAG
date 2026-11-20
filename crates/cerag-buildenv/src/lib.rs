//! Build environments and recipe synthesis (BP-35; ING-070 to ING-073, ING-090, CHG-040,
//! CHG-041, EVAL-072, EVAL-080).
//!
//! - [`detect`] finds how to build and test a repository, in order: `.cerag.yaml`, CI workflow
//!   definitions (run steps, without secrets or service containers), development containers,
//!   tool-version files, ecosystem conventions (ING-070).
//! - [`validate`] proves a [`Recipe`] by running it in BP-36's sandbox against the default branch:
//!   install with the network open to the registries only, then build and test with it closed. The
//!   result is stored per commit range ([`store`], ING-071); a repository with no validated recipe is
//!   "build unavailable" (ING-073).
//! - [`snapshot`] keeps a validated environment's warm dependencies, keyed by a hash of the
//!   toolchain, the lockfiles and the install command, and writes a container definition for it
//!   (ING-072).
//! - [`synth`] derives a recipe when none validates: a proposer tries one command at a time in the
//!   sandbox, which is snapshotted before each command and rolled back after a failure. Success is
//!   tests that run and behave as on the default branch; installation alone is not (ING-090).
//! - [`faults`] generates synthetic tasks by injecting faults, kept only when an existing test fails
//!   (EVAL-072); [`eval`] scores environment setup per language (EVAL-080).

pub mod container;
pub mod detect;
pub mod eval;
pub mod faults;
pub mod host;
mod recipe;
pub mod snapshot;
pub mod store;
pub mod synth;
pub mod tests_output;
pub mod validate;

pub use recipe::{Field, Recipe, Source};
