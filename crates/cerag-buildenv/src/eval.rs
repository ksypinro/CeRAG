//! The environment-setup evaluation (EVAL-080): on a held-out set of repositories, does CERAG get
//! the tests running and behaving? Reported per language. Detection plus validation first; when
//! that fails, synthesis.

use crate::synth::Synthesis;
use crate::tests_output::Counts;
use crate::validate::{Status, Validation};
use serde::Serialize;
use std::collections::BTreeMap;

/// One repository's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct Outcome {
    /// Name.
    pub name: String,
    /// Main language.
    pub language: String,
    /// `real` (a public repository) or `fixture` (a small project made for the test).
    pub kind: String,
    /// The commit.
    pub commit: String,
    /// Validation of the detected recipe.
    pub detected: Validation,
    /// Synthesis, when the detected recipe did not validate and synthesis ran.
    pub synthesis: Option<Synthesis>,
    /// Tests ran and behaved, by either route.
    pub success: bool,
    /// The behaving run's counts.
    pub tests: Option<Counts>,
    /// Wall-clock minutes, both routes.
    pub minutes: f64,
}

impl Outcome {
    /// Builds an outcome.
    pub fn new(
        name: &str,
        language: &str,
        kind: &str,
        detected: Validation,
        synthesis: Option<Synthesis>,
    ) -> Outcome {
        let via_detection = detected.status == Status::Success;
        let success = via_detection || synthesis.as_ref().is_some_and(|s| s.success);
        let tests = if via_detection {
            detected.tests
        } else {
            synthesis.as_ref().and_then(|s| s.tests)
        };
        let ms = detected.duration_ms
            + synthesis
                .as_ref()
                .map(|s| s.attempts.iter().map(|a| a.wall_ms).sum::<u64>())
                .unwrap_or(0);
        Outcome {
            name: name.into(),
            language: language.into(),
            kind: kind.into(),
            commit: detected.commit.clone(),
            detected,
            synthesis,
            success,
            tests,
            minutes: ms as f64 / 60_000.0,
        }
    }

    fn route(&self) -> &'static str {
        if self.detected.status == Status::Success {
            "detected recipe"
        } else if self.synthesis.as_ref().is_some_and(|s| s.success) {
            "synthesised"
        } else {
            "failed"
        }
    }
}

/// A Markdown report: per language, then per repository.
pub fn markdown(outcomes: &[Outcome]) -> String {
    let mut md = String::from(
        "# Environment-setup evaluation (EVAL-080)\n\n## Per language\n\n| Language | Repositories | Detected recipe validated | Synthesised | Success |\n|---|---|---|---|---|\n",
    );
    let mut by: BTreeMap<(&str, &str), Vec<&Outcome>> = BTreeMap::new();
    for o in outcomes {
        by.entry((o.language.as_str(), o.kind.as_str()))
            .or_default()
            .push(o);
    }
    for ((lang, kind), os) in &by {
        let n = os.len();
        let det = os.iter().filter(|o| o.detected.status == Status::Success).count();
        let syn = os
            .iter()
            .filter(|o| {
                o.detected.status != Status::Success && o.synthesis.as_ref().is_some_and(|s| s.success)
            })
            .count();
        let ok = os.iter().filter(|o| o.success).count();
        md.push_str(&format!("| {lang} ({kind}) | {n} | {det} | {syn} | {ok}/{n} |\n"));
    }
    md.push_str("\n## Per repository\n\n| Repository | Language | Commit | Route | Tests (passed/failed/skipped) | Attempts | Minutes | Why not |\n|---|---|---|---|---|---|---|---|\n");
    for o in outcomes {
        let tests = o
            .tests
            .map(|c| format!("{}/{}/{}", c.passed, c.failed, c.skipped))
            .unwrap_or_else(|| "—".into());
        let attempts = o
            .synthesis
            .as_ref()
            .map(|s| s.attempts.len().to_string())
            .unwrap_or_else(|| "—".into());
        let why = if o.success {
            String::new()
        } else {
            o.synthesis
                .as_ref()
                .and_then(|s| s.reason.clone())
                .or_else(|| o.detected.reason.clone())
                .unwrap_or_default()
        };
        md.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {:.1} | {} |\n",
            o.name,
            o.language,
            &o.commit[..o.commit.len().min(9)],
            o.route(),
            tests,
            attempts,
            o.minutes,
            why.replace('|', "/")
        ));
    }
    md
}
