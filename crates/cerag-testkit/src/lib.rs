//! Test harnesses shared by all crates.
//!
//! - [`determinism`]: run a function many times, sequentially and from several threads at once,
//!   and check that it returns the same bytes every time. Content addressing (BP-06) depends on this.
//! - [`golden`]: compare output for fixture cases with checked-in expectations, and rewrite the
//!   expectations when `UPDATE_GOLDEN=1` is set.
//! - [`secrets`]: seeded secrets of every supported kind, generated at runtime, for leak tests.

pub mod determinism;
pub mod golden;
pub mod secrets;

pub use determinism::{DeterminismOptions, assert_deterministic, check_deterministic};
pub use golden::{GoldenFailure, run_golden};
