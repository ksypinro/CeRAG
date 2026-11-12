//! Golden-file tests.
//!
//! A golden suite is a directory with one subdirectory per case:
//!
//! ```text
//! <suite>/<case>/input/...      inputs, read by the function under test
//! <suite>/<case>/expected.json  expected output, checked in
//! ```
//!
//! [`run_golden`] calls the function for each case and compares its output with `expected.json`.
//! With `UPDATE_GOLDEN=1` in the environment it rewrites the expectations instead. CI never sets
//! that variable, and code owners review any change to expectation files.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Name of the expectation file in each case directory.
pub const EXPECTED_FILE: &str = "expected.json";

/// One or more cases whose output did not match.
#[derive(Debug)]
pub struct GoldenFailure {
    /// Cases that failed, with a short reason each.
    pub cases: Vec<(String, String)>,
}

impl fmt::Display for GoldenFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "{} golden case(s) failed (set UPDATE_GOLDEN=1 to rewrite expectations):",
            self.cases.len()
        )?;
        for (case, why) in &self.cases {
            writeln!(f, "  {case}: {why}")?;
        }
        Ok(())
    }
}

impl std::error::Error for GoldenFailure {}

fn update_requested() -> bool {
    std::env::var("UPDATE_GOLDEN").is_ok_and(|v| v == "1")
}

fn case_dirs(suite: &Path) -> io::Result<Vec<PathBuf>> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(suite)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    Ok(dirs)
}

/// Runs every case in `suite`. `f` receives the case directory and returns the actual output.
///
/// Returns the number of cases run. Fails if the suite has no cases, so that a mistyped path cannot
/// pass silently.
pub fn run_golden<F>(suite: &Path, f: F) -> Result<usize, GoldenFailure>
where
    F: Fn(&Path) -> String,
{
    let dirs = case_dirs(suite).map_err(|e| GoldenFailure {
        cases: vec![(suite.display().to_string(), format!("cannot read suite: {e}"))],
    })?;
    if dirs.is_empty() {
        return Err(GoldenFailure {
            cases: vec![(suite.display().to_string(), "suite has no cases".into())],
        });
    }
    let update = update_requested();
    let mut failures = Vec::new();
    for dir in &dirs {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let actual = f(dir);
        let expected_path = dir.join(EXPECTED_FILE);
        if update {
            if let Err(e) = fs::write(&expected_path, &actual) {
                failures.push((name, format!("cannot write expectation: {e}")));
            }
            continue;
        }
        match fs::read_to_string(&expected_path) {
            Ok(expected) if expected == actual => {}
            Ok(expected) => {
                let line = expected
                    .lines()
                    .zip(actual.lines())
                    .position(|(a, b)| a != b)
                    .map_or_else(
                        || {
                            format!(
                                "outputs differ in length ({} vs {} lines)",
                                expected.lines().count(),
                                actual.lines().count()
                            )
                        },
                        |i| format!("first difference at line {}", i + 1),
                    );
                failures.push((name, line));
            }
            Err(e) => failures.push((name, format!("missing {EXPECTED_FILE}: {e}"))),
        }
    }
    if failures.is_empty() {
        Ok(dirs.len())
    } else {
        Err(GoldenFailure { cases: failures })
    }
}
