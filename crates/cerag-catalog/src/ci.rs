//! Bounded, redacted CI records and same-input test history (BP-47).

pub mod reports;
mod store;

pub use store::{Build, Query};

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

pub use cerag_core::ci::{Excerpt, INPUT_CAP, Job, Run, Status, Step};
pub use cerag_sandbox::output::ci_excerpt as excerpt;
/// Maximum reports attached to one job.
pub const REPORT_CAP: usize = 16;
/// Maximum test records in one job.
pub const TEST_CAP: usize = 10_000;
/// Default number of recent outcomes used for flakiness.
pub const HISTORY_WINDOW: usize = 20;
/// Maximum supported history window.
pub const MAX_HISTORY_WINDOW: usize = 100;

/// Structured CI artifacts attached to one job.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Reports {
    /// Test results.
    pub tests: Vec<TestResult>,
    /// Hit lines, with test identities only when the source provides them.
    pub coverage: Vec<Coverage>,
    /// Static-analysis findings.
    pub diagnostics: Vec<Diagnostic>,
}

/// One JUnit result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestResult {
    /// Suite or class identifier.
    pub class: String,
    /// Case name as reported by the framework.
    pub name: String,
    /// Repository-relative source path, when present.
    pub path: Option<String>,
    /// Test outcome.
    pub status: Status,
    /// Elapsed milliseconds, when supplied.
    pub duration_ms: Option<u64>,
}

/// A covered line from one CI report.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Coverage {
    /// The test name (LCOV `TN`), or none for aggregate data.
    pub test: Option<String>,
    /// Repository-relative path.
    pub path: String,
    /// One-based line.
    pub line: u32,
}

/// A diagnostic from a CI analysis tool.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    /// Rule ID.
    pub rule: String,
    /// Severity.
    pub level: String,
    /// First physical location, if present.
    pub path: Option<String>,
    /// Start line, if present.
    pub line: Option<u32>,
    /// Redacted diagnostic text.
    pub message: Excerpt,
}

/// Per-case history over the selected window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct History {
    /// Most recent results first.
    pub results: Vec<Outcome>,
    /// Number of passes.
    pub passes: usize,
    /// Number of failures.
    pub failures: usize,
    /// Fraction of adjacent pass/fail pairs on the same commit and job that disagree.
    pub flakiness: Option<f64>,
}

/// One historical result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    /// Git input.
    pub commit: String,
    /// Run identifier.
    pub run: String,
    /// Job name.
    pub job: String,
    /// Run start time.
    pub started_at: u64,
    /// Test status.
    pub status: Status,
    /// Duration in milliseconds.
    pub duration_ms: Option<u64>,
}

impl History {
    pub(crate) fn from_results(results: Vec<Outcome>) -> Self {
        use std::collections::HashMap;
        let mut last = HashMap::new();
        let mut pairs = 0;
        let mut flips = 0;
        let mut passes = 0;
        let mut failures = 0;
        for result in &results {
            match result.status {
                Status::Passed => passes += 1,
                Status::Failed => failures += 1,
                _ => continue,
            }
            if let Some(previous) = last.insert((&result.commit, &result.job), result.status) {
                pairs += 1;
                flips += usize::from(previous != result.status);
            }
        }
        Self {
            results,
            passes,
            failures,
            flakiness: (pairs != 0).then(|| flips as f64 / f64::from(pairs)),
        }
    }
}

/// Read a regular input file without following directory entries supplied by a report.
pub fn read(path: &Path) -> Result<String, String> {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err("CI input must be a regular file".into());
    }
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(INPUT_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > INPUT_CAP {
        return Err("CI input exceeds 4 MiB".into());
    }
    String::from_utf8(bytes).map_err(|_| "CI input must be UTF-8".into())
}

pub(crate) fn clean(text: &str, cap: usize) -> String {
    let mut redacted = cerag_sandbox::output::redact(text);
    if redacted.len() > cap {
        redacted.truncate(redacted.floor_char_boundary(cap));
    }
    redacted
}
