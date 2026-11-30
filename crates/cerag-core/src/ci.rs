//! Shared provider and catalogue CI metadata.

use crate::trust::{Labeled, SourceKind, SourceRef, TrustClass};
use serde::{Deserialize, Serialize};

/// Maximum bytes read from one CI report or log.
pub const INPUT_CAP: u64 = 4 << 20;

/// CI job or step state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Waiting to run.
    Queued,
    /// Executing.
    Running,
    /// Succeeded.
    Passed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
    /// Did not run.
    Skipped,
    /// Provider returned an unrecognised state.
    Unknown,
}

impl Status {
    /// Names accepted by the CLI and tool.
    pub const NAMES: [&str; 7] = [
        "queued",
        "running",
        "passed",
        "failed",
        "cancelled",
        "skipped",
        "unknown",
    ];

    /// Normalizes a source status.
    pub fn parse(s: &str) -> Self {
        match s {
            "queued" | "pending" | "created" | "waiting" | "scheduled" => Self::Queued,
            "in_progress" | "running" => Self::Running,
            "passed" | "success" => Self::Passed,
            "failed" | "failure" | "timed_out" | "startup_failure" => Self::Failed,
            "cancelled" | "canceled" => Self::Cancelled,
            "skipped" | "neutral" => Self::Skipped,
            _ => Self::Unknown,
        }
    }

    /// Stable serialized name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
            Self::Unknown => "unknown",
        }
    }
}

/// One provider execution. Its identifier includes the provider and attempt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    /// Provider-scoped run identifier.
    pub id: String,
    /// Full Git object ID.
    pub commit: String,
    /// Start time in Unix seconds (local ingestion time if absent).
    pub started_at: u64,
}

/// One named step in execution order.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step {
    /// Step name.
    pub name: String,
    /// Step status.
    pub status: Status,
}

/// Untrusted diagnostic text, with the C-27 scan result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Excerpt {
    /// Redacted, bounded text and its provenance.
    pub text: Labeled<String>,
    /// Whether the original text matched the injection detector.
    pub suspected_injection: bool,
}

/// One completed or pending CI job.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Job {
    /// Provider-scoped execution.
    pub run: Run,
    /// Job ID, including any provider attempt identity.
    pub id: String,
    /// Job display name.
    pub name: String,
    /// Job status.
    pub status: Status,
    /// Steps in execution order.
    pub steps: Vec<Step>,
    /// Untrusted failure diagnostics.
    pub failure: Option<Excerpt>,
}

impl Excerpt {
    /// Labels a bounded, already redacted diagnostic with its untrusted provenance.
    pub fn redacted(value: String, source: String, suspected_injection: bool) -> Self {
        Self {
            text: Labeled::new(
                value,
                TrustClass::External,
                SourceRef::new(SourceKind::Log, source),
            ),
            suspected_injection,
        }
    }
}

impl Job {
    /// The first failed step, if the source supplies steps.
    pub fn failing_step(&self) -> Option<&str> {
        self.steps
            .iter()
            .find(|s| s.status == Status::Failed)
            .map(|s| s.name.as_str())
    }
}
