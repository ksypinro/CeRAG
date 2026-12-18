//! Independent verification (BP-38; VER-001 to VER-036, VER-107; controls C-40, C-42).
//!
//! [`verify`] checks any diff (VER-003) the same way:
//!
//! 1. **Independence (VER-001).** Fresh checkouts of the base commit, made for this run; the patch
//!    applied; nothing reused from the author's workspace. Every command runs in a new sandbox with
//!    the network closed (VER-024), through a [`runner::Runner`].
//! 2. **Trusted configuration (VER-002).** The recipe (build, test and lint commands) is detected
//!    on the *base* checkout, so a patch cannot change how it is judged; configuration the patch
//!    changes is reported and flagged for elevated review ([`tamper`], C01 to C04).
//! 3. **Gates** ([`gates`]): G0 patch integrity, G1 syntax and format, G2 build and type check, G3
//!    lint (new findings only), G4 existing tests, G5 new tests (fail to pass), G6 test integrity,
//!    G7 static security (two engines, BP-39), G8 secrets in the diff, message and logs, G9
//!    dependencies, licences and lockfiles (BP-39). Each is blocking, warning or informational by
//!    [`Policy`] (VER-005, defaults from Section 14.3).
//! 4. **Four test runs** (VER-021, VER-033): base tests on base code, base tests on patched code
//!    (replay), the patch's tests on base code (must fail), the patch's tests on patched code (must
//!    pass). Failures are retried and judged flaky only if they also fail on the base (VER-023).
//! 5. **Outputs (VER-004):** a [`report::Report`] (recorded environment, commands, seeds and tool
//!    versions for reproducibility, VER-006, VER-027), findings in SARIF and tests in JUnit form.
//!    Failures reach the author distilled ([`extras::distill`], VER-107).

pub mod advanced;
pub mod attest;
pub mod authorship;
pub mod corpus;
pub mod coverage;
pub mod deps;
pub mod differential;
pub mod extras;
pub mod gates;
pub mod judges;
pub mod mutation;
pub mod patch;
pub mod property;
pub mod refeval;
pub mod replay;
pub mod report;
pub mod runner;
pub mod scope;
pub mod security;
pub mod select;
pub mod tamper;
pub mod trees;
pub mod uncertainty;

pub use gates::{Services, verify, verify_full, verify_with};

pub(crate) use cerag_authz::b64 as authz_b64;

use serde::Serialize;
use std::collections::BTreeMap;

/// A gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
pub enum GateId {
    /// Patch integrity.
    G0,
    /// Syntax and format.
    G1,
    /// Build and type check.
    G2,
    /// Lint.
    G3,
    /// Existing tests.
    G4,
    /// New tests: fail on the base, pass with the patch.
    G5,
    /// Test integrity.
    G6,
    /// Static security analysis.
    G7,
    /// Secrets in the diff, message and logs.
    G8,
    /// Dependencies, licences and lockfiles.
    G9,
    /// Changed-line coverage, mutation adequacy and differential behaviour.
    G10,
    /// Scope, size and protected paths.
    G11,
    /// Independent review and security validation.
    G12,
    /// The uncertainty statement and the attestation.
    G13,
    /// Property-based, fuzz and formal checks where the project has them (VER-102, VER-109).
    G14,
}

impl GateId {
    /// Every gate, in order.
    pub const ALL: [GateId; 15] = [
        GateId::G0,
        GateId::G1,
        GateId::G2,
        GateId::G3,
        GateId::G4,
        GateId::G5,
        GateId::G6,
        GateId::G7,
        GateId::G8,
        GateId::G9,
        GateId::G10,
        GateId::G11,
        GateId::G12,
        GateId::G13,
        GateId::G14,
    ];

    /// Parses `G4` (or `g4`).
    pub fn parse(s: &str) -> Option<GateId> {
        GateId::ALL
            .into_iter()
            .find(|g| format!("{g:?}").eq_ignore_ascii_case(s.trim()))
    }

    /// The gate's name.
    pub fn name(self) -> &'static str {
        match self {
            GateId::G0 => "patch integrity",
            GateId::G1 => "syntax and format",
            GateId::G2 => "build and type check",
            GateId::G3 => "lint",
            GateId::G4 => "existing tests",
            GateId::G5 => "new tests",
            GateId::G6 => "test integrity",
            GateId::G7 => "static security",
            GateId::G8 => "secrets",
            GateId::G9 => "dependencies",
            GateId::G10 => "coverage and adequacy",
            GateId::G11 => "scope and policy",
            GateId::G12 => "independent review",
            GateId::G13 => "report and attestation",
            GateId::G14 => "property, fuzz and formal checks",
        }
    }
}

/// What kind of change the plan declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A bug fix: needs a test that fails before and passes after.
    Fix,
    /// A feature: the same.
    Feature,
    /// Behaviour-preserving: existing tests must pass unchanged; no new tests needed (VER-022).
    Refactor,
}

/// How a gate's failure counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Blocks the change.
    Blocking,
    /// Reported as a warning.
    Warning,
    /// Reported only.
    Informational,
}

/// Gate modes (VER-005).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Policy {
    /// Mode per gate.
    pub modes: BTreeMap<GateId, Mode>,
    /// Retries of a failing test run before it is judged (VER-023).
    pub retries: u32,
    /// Base runs used to judge flakiness.
    pub base_runs: u32,
}

impl Policy {
    /// The defaults of Section 14.3, for a kind of change: every gate blocking, except G5 for
    /// refactors (informational).
    pub fn defaults(kind: Kind) -> Policy {
        let mut modes = BTreeMap::new();
        for g in [
            GateId::G0,
            GateId::G1,
            GateId::G2,
            GateId::G3,
            GateId::G4,
            GateId::G5,
            GateId::G6,
            GateId::G8,
        ] {
            modes.insert(g, Mode::Blocking);
        }
        if kind == Kind::Refactor {
            modes.insert(GateId::G5, Mode::Informational);
        }
        // Section 14.3: coverage is a warning; the review model is advisory until its precision is
        // measured (VER-108); the report and attestation must be produced.
        modes.insert(GateId::G10, Mode::Warning);
        modes.insert(GateId::G11, Mode::Blocking);
        modes.insert(GateId::G12, Mode::Informational);
        modes.insert(GateId::G13, Mode::Blocking);
        // A formal check's result is a gate (VER-109); a counterexample the patch introduces blocks.
        modes.insert(GateId::G14, Mode::Blocking);
        Policy {
            modes,
            retries: 2,
            base_runs: 3,
        }
    }

    /// A gate's mode.
    pub fn mode(&self, g: GateId) -> Mode {
        self.modes.get(&g).copied().unwrap_or(Mode::Blocking)
    }
}

/// A gate's outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Passed.
    Passed,
    /// Failed.
    Failed,
    /// Passed with warnings, or failed a warning-only check.
    Warning,
    /// Could not be run (VER-025): "not verified by execution".
    NotVerified,
    /// Does not apply.
    Skipped,
}

/// A gate's result.
#[derive(Debug, Clone, Serialize)]
pub struct GateResult {
    /// Gate.
    pub gate: GateId,
    /// Status.
    pub status: Status,
    /// Mode under the policy.
    pub mode: Mode,
    /// One line for people.
    pub summary: String,
    /// Findings.
    pub findings: Vec<tamper::Finding>,
    /// Gate-specific detail.
    pub details: serde_json::Value,
}

/// The overall verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every blocking gate passed.
    Pass,
    /// A blocking gate failed.
    Fail,
    /// No blocking gate failed, but an execution gate could not run (VER-025).
    NotVerified,
}

/// A gate in the pipeline (implementation plan, Section 4: the `cerag-verify` interface).
pub trait Gate {
    /// Which gate.
    fn id(&self) -> GateId;
    /// Whether it applies to this change.
    fn applies(&self, ctx: &gates::Context) -> bool;
    /// Runs it.
    fn run(&self, ctx: &mut gates::Context) -> GateResult;
}
