//! Candidate-bound lifecycle shared by both run modes.

use serde::{Deserialize, Serialize};

/// A managed run's driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Recorded model replies drive the run.
    Reference,
    /// A client calls the managed write profile.
    External,
}

/// A run's durable lifecycle position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A pinned task awaits planning.
    Intake,
    /// A plan is required.
    Plan,
    /// A trusted operator must approve the plan.
    AwaitPlanApproval,
    /// Workspace and conventions must be prepared.
    PrepareWorkspace,
    /// The agent may edit.
    Edit,
    /// The controller checks the candidate.
    Check,
    /// An observed failure requires diagnosis.
    Diagnose,
    /// The agent reviews the checked diff against the plan.
    SelfReview,
    /// The controller independently verifies the candidate.
    Verify,
    /// The controller prepares a proposal.
    Propose,
    /// A reserved CI round awaits a result.
    AwaitCi,
    /// A trusted human decision is pending.
    AwaitHumanReview,
    /// The operator must explicitly accept a change of base.
    AwaitRebase,
    /// A typed outcome has been recorded.
    Stopped,
}

/// Why a run stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// A reviewer approved the proposal.
    Success,
    /// A reviewer rejected the proposal.
    Rejected,
    /// The managed workspace has no changes to propose.
    NoChange,
    /// The operator cancelled the run.
    Cancelled,
    /// A budget dimension is exhausted.
    Budget(String),
    /// Checks failed without progress.
    NoProgress,
    /// An operation exceeded policy.
    PolicyViolation,
    /// Progress requires information or permission.
    Blocked,
    /// Blocking task information or acceptance criteria are absent.
    MissingInformation,
    /// Infrastructure failed or did not return a usable result.
    Infrastructure,
    /// The second CI round failed.
    CiFailed,
}

/// The identity shared by candidate-specific evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// Pinned base commit.
    pub base: String,
    /// BLAKE3 of the exact patch bytes.
    pub patch: String,
}

impl Candidate {
    /// Identifies a patch relative to its base.
    pub fn new(base: &str, patch: &str) -> Self {
        Self {
            base: base.into(),
            patch: blake3::hash(patch.as_bytes()).to_hex().to_string(),
        }
    }
}

/// A trusted observation the controller applies to the lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    /// Intake is complete.
    BeginPlan,
    /// The validated plan is recorded.
    Planned {
        /// Whether plan approval is required.
        approval: bool,
    },
    /// A trusted operator approved the plan.
    PlanApproved,
    /// The pinned workspace and conventions are ready.
    WorkspaceReady,
    /// The candidate changed. All earlier evidence is invalidated.
    Changed(Candidate),
    /// Applicable formatting completed for this candidate.
    Formatted(Candidate),
    /// The preliminary checks passed.
    Checked(Candidate),
    /// The self-review completed.
    Reviewed(Candidate),
    /// Full independent verification passed.
    Verified(Candidate),
    /// A calibrated intent judge vetoed the current verified candidate.
    IntentVeto(Candidate),
    /// A completed check failed. Its identity refers to durable evidence.
    Failed(String),
    /// The agent diagnosed the observed failure.
    Diagnosed(String),
    /// The controller durably prepared a proposal.
    Proposed {
        /// Verified candidate.
        candidate: Candidate,
        /// Whether CI is reserved for the proposal.
        ci: bool,
    },
    /// Reserved CI passed.
    CiPassed,
    /// A reviewer requested a revision.
    RevisionRequested,
    /// The target branch moved.
    TargetMoved,
    /// A trusted operator completed an explicit rebase.
    Rebased(String),
    /// The run stopped for a recorded reason.
    Stopped(Stop),
    /// The last durable workspace checkpoint was restored.
    Resumed,
}

/// Reduced lifecycle state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    state: State,
    base: String,
    candidate: Option<Candidate>,
    failure: Option<String>,
    stop: Option<Stop>,
    suspended: Option<State>,
}

impl Run {
    /// Opens a run at a previously pinned commit.
    pub fn new(base: String) -> Self {
        Self {
            state: State::Intake,
            base,
            candidate: None,
            failure: None,
            stop: None,
            suspended: None,
        }
    }

    /// Current lifecycle position.
    pub fn state(&self) -> State {
        self.state
    }

    /// Current pinned commit.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Current candidate, when one exists.
    pub fn candidate(&self) -> Option<&Candidate> {
        self.candidate.as_ref()
    }

    /// Current stop reason, if stopped.
    pub fn stop(&self) -> Option<&Stop> {
        self.stop.as_ref()
    }

    /// Evidence required by the next diagnosis.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Applies one observation, rejecting invalid transitions without changing state.
    pub fn apply(&mut self, event: &Event) -> Result<(), String> {
        use Event::*;
        use State as S;
        self.state = match (self.state, event) {
            (S::Intake, BeginPlan) => S::Plan,
            (S::Plan, Planned { approval: true }) => S::AwaitPlanApproval,
            (S::Plan, Planned { approval: false }) | (S::AwaitPlanApproval, PlanApproved) => {
                S::PrepareWorkspace
            }
            (S::PrepareWorkspace, WorkspaceReady) => S::Edit,
            (S::Edit | S::Check | S::SelfReview | S::Verify | S::Propose, Changed(c))
                if c.base == self.base =>
            {
                self.candidate = Some(c.clone());
                S::Edit
            }
            (S::Edit, Formatted(c)) if self.candidate() == Some(c) => S::Check,
            (S::Check, Checked(c)) if self.candidate() == Some(c) => S::SelfReview,
            (S::SelfReview, Reviewed(c)) if self.candidate() == Some(c) => S::Verify,
            (S::Verify, Verified(c)) if self.candidate() == Some(c) => S::Propose,
            (S::Propose, IntentVeto(c)) if self.candidate() == Some(c) => S::Edit,
            (S::Check | S::Verify | S::AwaitCi, Failed(id)) if !id.is_empty() => {
                self.failure = Some(id.clone());
                S::Diagnose
            }
            (S::Diagnose, Diagnosed(id)) if self.failure.as_ref() == Some(id) => {
                self.failure = None;
                S::Edit
            }
            (S::Propose, Proposed { candidate, ci }) if self.candidate() == Some(candidate) => {
                if *ci {
                    S::AwaitCi
                } else {
                    S::AwaitHumanReview
                }
            }
            (S::AwaitCi, CiPassed) => S::AwaitHumanReview,
            (S::AwaitHumanReview, RevisionRequested) => S::Edit,
            (S::Propose, TargetMoved) => S::AwaitRebase,
            (S::AwaitRebase, Rebased(base)) if !base.is_empty() && base != &self.base => {
                self.base.clone_from(base);
                self.candidate = None;
                S::Edit
            }
            (S::Stopped, Resumed) if self.stop == Some(Stop::Cancelled) => {
                let state = self.suspended.take().ok_or("missing suspended state")?;
                self.stop = None;
                state
            }
            (state, Event::Stopped(reason)) if may_stop(state, reason) => {
                self.suspended = (*reason == Stop::Cancelled).then_some(state);
                self.stop = Some(reason.clone());
                S::Stopped
            }
            (state, event) => return Err(format!("invalid transition from {state:?} on {event:?}")),
        };
        Ok(())
    }
}

fn may_stop(state: State, reason: &Stop) -> bool {
    match reason {
        Stop::Success | Stop::Rejected => state == State::AwaitHumanReview,
        Stop::CiFailed => state == State::AwaitCi,
        _ => state != State::Stopped,
    }
}
