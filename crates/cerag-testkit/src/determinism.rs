//! Determinism checks.
//!
//! A function is deterministic when every call returns byte-identical output, whatever the number of
//! threads running at the same time. Extractors, index builders and tools must pass this check.

use std::fmt;
use std::thread;

/// How hard to check.
#[derive(Debug, Clone)]
pub struct DeterminismOptions {
    /// Sequential runs on the calling thread.
    pub runs: usize,
    /// For each entry, that many threads call the function concurrently.
    pub thread_counts: Vec<usize>,
}

impl Default for DeterminismOptions {
    fn default() -> Self {
        Self {
            runs: 20,
            thread_counts: vec![1, 8],
        }
    }
}

/// The first output that differed from the reference output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// Which run produced the differing output, for example `sequential run 3` or `thread 5 of 8`.
    pub run: String,
    /// Byte offset of the first difference.
    pub first_difference_at: usize,
    /// Length of the reference output.
    pub expected_len: usize,
    /// Length of the differing output.
    pub actual_len: usize,
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} differs from the first run at byte {} (lengths {} and {})",
            self.run, self.first_difference_at, self.expected_len, self.actual_len
        )
    }
}

fn compare(reference: &[u8], other: &[u8], run: String) -> Result<(), Mismatch> {
    if reference == other {
        return Ok(());
    }
    let first = reference
        .iter()
        .zip(other)
        .position(|(a, b)| a != b)
        .unwrap_or(reference.len().min(other.len()));
    Err(Mismatch {
        run,
        first_difference_at: first,
        expected_len: reference.len(),
        actual_len: other.len(),
    })
}

/// Runs `f` repeatedly and concurrently, and returns the first mismatch, if any.
pub fn check_deterministic<F>(f: F, opts: &DeterminismOptions) -> Result<(), Mismatch>
where
    F: Fn() -> Vec<u8> + Sync,
{
    let reference = f();
    for i in 1..opts.runs {
        compare(&reference, &f(), format!("sequential run {i}"))?;
    }
    for &n in &opts.thread_counts {
        let outputs: Vec<Vec<u8>> = thread::scope(|s| {
            let handles: Vec<_> = (0..n).map(|_| s.spawn(&f)).collect();
            handles
                .into_iter()
                .map(|h| h.join().expect("function under test panicked"))
                .collect()
        });
        for (i, out) in outputs.iter().enumerate() {
            compare(&reference, out, format!("thread {} of {n}", i + 1))?;
        }
    }
    Ok(())
}

/// Panics with a readable message if `f` is not deterministic under the default options.
pub fn assert_deterministic<F>(name: &str, f: F)
where
    F: Fn() -> Vec<u8> + Sync,
{
    if let Err(m) = check_deterministic(f, &DeterminismOptions::default()) {
        panic!("{name} is not deterministic: {m}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn accepts_a_pure_function() {
        assert_deterministic("pure", || b"same every time".to_vec());
    }

    #[test]
    fn reports_the_first_difference() {
        let counter = AtomicUsize::new(0);
        let err = check_deterministic(
            || format!("value-{}", counter.fetch_add(1, Ordering::SeqCst).min(1)).into_bytes(),
            &DeterminismOptions {
                runs: 3,
                thread_counts: vec![],
            },
        )
        .unwrap_err();
        assert_eq!(err.run, "sequential run 1");
        assert_eq!(err.first_difference_at, 6);
    }

    #[test]
    fn detects_differences_between_threads() {
        let counter = AtomicUsize::new(0);
        let result = check_deterministic(
            || {
                let n = counter.fetch_add(1, Ordering::SeqCst);
                if n >= 3 {
                    b"late".to_vec()
                } else {
                    b"early".to_vec()
                }
            },
            &DeterminismOptions {
                runs: 1,
                thread_counts: vec![4],
            },
        );
        assert!(result.is_err());
    }
}
