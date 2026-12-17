//! Durable intake, campaign approval, and tenant-scoped execution (BP-52).

pub mod intake;
pub mod store;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Error returned by background intake, admission, and scheduling.
pub type Result<T> = std::result::Result<T, String>;

/// Generate a URL-safe, unguessable identity for a job, campaign, or lease.
pub fn identifier() -> Result<String> {
    let mut bytes = [0; 24];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(blake3::hash(&bytes).to_hex()[..48].to_string())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// The repository scope pinned before execution.
pub struct Target {
    /// Canonical owner and repository name.
    pub repository: String,
    /// The pinned target commit.
    pub base: String,
    /// Review team charged for publication capacity.
    pub team: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// An inclusive minimum sample size and an exclusive halt threshold.
pub struct Threshold {
    /// Halt if the observed percentage exceeds this value.
    pub percent: u8,
    /// Number of completed observations required before evaluating the rate.
    pub minimum: u32,
}

impl Threshold {
    fn valid(self, targets: usize) -> bool {
        self.percent <= 100 && self.minimum > 0 && self.minimum as usize <= targets
    }

    /// Evaluate the threshold using integer arithmetic.
    pub fn exceeded(self, failures: u32, total: u32) -> bool {
        total >= self.minimum && u64::from(failures) * 100 > u64::from(total) * u64::from(self.percent)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Immutable specification covered by the sample approval digest.
pub struct CampaignSpec {
    /// Allow-listed task category.
    pub category: String,
    /// Task context provided to the managed controller.
    pub task: String,
    /// Pinned repositories in scope.
    pub targets: Vec<Target>,
    /// Start the bounded sample without publishing drafts.
    pub sample: BTreeSet<String>,
    /// Execution failure halt threshold.
    pub failure: Threshold,
    /// Final review rejection halt threshold.
    pub rejection: Threshold,
    /// Scheduling priority shared by every target in the batch.
    pub priority: i32,
    /// Managed execution attempts available, including sample runs, retries and resumptions.
    /// The campaign halts when it is spent and work remains.
    pub budget: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Campaign lifecycle and approval status.
pub enum CampaignState {
    /// Waiting for an owner to start the sample.
    Created,
    /// Sample runs are executing.
    Sampling,
    /// Verified sample awaits the campaign owner.
    AwaitingApproval,
    /// Approved targets may execute.
    Active,
    /// Admission stopped by the owner or a threshold.
    Halted,
    /// Every approved target reached its final outcome.
    Completed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
/// The owner, immutable specification, and recorded approvals.
pub struct Campaign {
    /// Authorized CERAG principal approving the campaign.
    pub owner: String,
    /// Immutable approved input.
    pub spec: CampaignSpec,
    /// Current lifecycle status.
    pub state: CampaignState,
    /// Identity of the verified sample results and campaign specification.
    pub sample_digest: Option<String>,
    /// Sample identity approved by the owner.
    pub approved_digest: Option<String>,
    /// Recorded reason the campaign stopped admitting work.
    pub halt_reason: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
/// Durable state of one repository run.
pub enum State {
    /// Ready for managed execution.
    Queued,
    /// Waiting on a human approval.
    Waiting,
    /// Verified and awaiting publication capacity.
    Ready,
    /// A confirmed draft awaits disposition.
    Review,
    /// A closed draft awaiting a final disposition.
    Closed,
    /// An ambiguous publication undergoing read-only reconciliation.
    Unresolved,
    /// Withdrawn without a reviewer rejection.
    Withdrawn,
    /// Sample verified without publication.
    Verified,
    /// The managed workspace had an empty diff.
    NoChange,
    /// Execution or verification failed.
    Failed,
    /// Policy or input prevented safe progress.
    Blocked,
    /// Case withdrawn by a campaign halt.
    Cancelled,
    /// GitHub confirmed the reviewed draft was merged.
    Accepted,
    /// The authorized reviewer recorded rejection.
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// Next executor step, used to reserve the appropriate capacity.
pub enum Work {
    /// Run or continue managed execution and verification.
    Execute,
    /// Publish a verified draft using a capacity reservation.
    Publish,
    /// Observe the GitHub draft disposition.
    Review,
    /// Read GitHub state after interrupted publication.
    Reconcile,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
/// Persistent link between one scheduled target and its managed run journal.
pub struct Job {
    /// Stable managed run identity.
    pub id: String,
    /// CERAG principal mapped from the authenticated source.
    pub requester: String,
    /// Pinned repository, base, and review team.
    pub target: Target,
    /// Allow-listed task category.
    pub category: String,
    /// Task context provided to the managed controller.
    pub task: String,
    /// Parent campaign, if any.
    pub campaign: Option<String>,
    /// Start the bounded sample without publishing drafts.
    pub sample: bool,
    #[serde(default)]
    /// Source GitHub issue number, when the run starts from a ticket.
    pub issue: Option<u64>,
    /// Code-owner teams for the verified candidate.
    #[serde(default)]
    pub review_teams: BTreeSet<String>,
    /// Code-owner reviewers for the verified candidate.
    #[serde(default)]
    pub reviewers: BTreeSet<String>,
    /// Current lifecycle status.
    pub state: State,
    /// Recorded signed-report digest, if verification completed.
    pub evidence: Option<String>,
    /// GitHub pull-request number, if one was confirmed.
    pub draft: Option<u64>,
    /// Operator-facing state or failure detail.
    pub reason: Option<String>,
    /// Queue creation time as Unix seconds.
    pub created: i64,
    /// Earliest time the next step may start, as Unix seconds.
    pub ready: i64,
    /// Transient retry count for the current step.
    pub retries: u8,
    /// Managed execution attempts charged to the campaign budget.
    #[serde(default)]
    pub attempts: u32,
    /// Current executor reservation, if a step is running.
    pub lease: Option<String>,
    // Keep this after a draft closes so the team rate window still applies.
    /// Time of the draft reservation, as Unix seconds.
    pub publication: Option<i64>,
}

impl Job {
    /// Initialize a queued run with its trusted, pinned scope.
    pub fn new(
        id: String,
        requester: String,
        target: Target,
        task: String,
        category: String,
        now: i64,
    ) -> Self {
        Self {
            id,
            requester,
            target,
            task,
            category,
            campaign: None,
            sample: false,
            issue: None,
            review_teams: BTreeSet::new(),
            reviewers: BTreeSet::new(),
            state: State::Queued,
            evidence: None,
            draft: None,
            reason: None,
            created: now,
            ready: now,
            retries: 0,
            attempts: 0,
            lease: None,
            publication: None,
        }
    }

    /// Select the next runnable step for the current state.
    pub fn work(&self) -> Option<Work> {
        match self.state {
            State::Queued | State::Waiting => Some(Work::Execute),
            State::Ready => Some(Work::Publish),
            State::Review => Some(Work::Review),
            State::Unresolved => Some(Work::Reconcile),
            _ => None,
        }
    }

    /// Document a step outcome and clear retry accounting.
    pub fn record(&mut self, state: State, reason: Option<String>, now: i64) {
        self.state = state;
        self.reason = reason;
        self.ready = now;
        self.retries = 0;
    }

    /// Defer transient work with bounded backoff.
    pub fn retry(&mut self, reason: String, now: i64) -> bool {
        self.reason = Some(reason);
        if self.retries == 3 {
            return false;
        }
        self.ready = now + [5, 30, 120][usize::from(self.retries)];
        self.retries += 1;
        true
    }
}

#[derive(Clone, Copy)]
/// Capacity settings shared by all jobs in a tenant.
pub struct Limits {
    /// Maximum simultaneous overlay and verification jobs.
    pub concurrent: usize,
    /// Maximum open drafts and pending publication reservations per team.
    pub open_per_team: usize,
    /// Maximum open drafts and pending reservations per requested reviewer.
    pub open_per_reviewer: usize,
    /// Maximum draft reservations per team in a rolling hour.
    pub drafts_per_hour: usize,
}

#[derive(Default, Serialize, Deserialize)]
/// Per-tenant data updated as one atomic Postgres transaction.
pub struct Queue {
    /// Repository runs by managed run ID.
    pub jobs: BTreeMap<String, Job>,
    /// Campaigns by immutable campaign ID.
    pub campaigns: BTreeMap<String, Campaign>,
    receipts: BTreeMap<String, String>,
}

#[derive(Default, Serialize)]
/// Campaign outcome counts and observed rate denominators.
pub struct Outcomes {
    /// Terminal execution or verification failures.
    pub failures: u32,
    /// Eligible targets with a terminal execution outcome.
    pub executed: u32,
    /// Final reviewer rejections.
    pub rejections: u32,
    /// Final acceptance or rejection dispositions.
    pub reviewed: u32,
    /// Count of targets by lifecycle state.
    pub states: BTreeMap<String, usize>,
}

impl Queue {
    /// Call with a database transaction: a receipt never exists without its job.
    pub fn enqueue(&mut self, source: String, job: Job) -> String {
        self.receipts
            .entry(source)
            .or_insert_with(|| {
                let id = job.id.clone();
                self.jobs.insert(id.clone(), job);
                id
            })
            .clone()
    }

    /// Find the originally accepted run for a provider event.
    pub fn receipt(&self, source: &str) -> Option<&str> {
        self.receipts.get(source).map(String::as_str)
    }

    /// Validate and record a new immutable campaign.
    pub fn create(&mut self, id: String, owner: String, spec: CampaignSpec) -> Result<()> {
        let repositories: BTreeSet<_> = spec.targets.iter().map(|t| &t.repository).collect();
        if owner.is_empty()
            || spec.task.trim().is_empty()
            || spec.category.is_empty()
            || repositories.is_empty()
            || repositories.len() != spec.targets.len()
            || spec.sample.is_empty()
            || spec.sample.len() > 3
            || spec.sample.iter().any(|repo| !repositories.contains(repo))
            || !spec.failure.valid(repositories.len())
            || !spec.rejection.valid(repositories.len())
            || (spec.budget as usize) < spec.targets.len() + spec.sample.len()
        {
            return Err("invalid campaign targets, sample, budget, or thresholds".into());
        }
        if self.campaigns.contains_key(&id) {
            return Err("campaign ID already exists".into());
        }
        self.campaigns.insert(
            id,
            Campaign {
                owner,
                spec,
                state: CampaignState::Created,
                sample_digest: None,
                approved_digest: None,
                halt_reason: None,
            },
        );
        Ok(())
    }

    fn owned(&mut self, id: &str, owner: &str) -> Result<&mut Campaign> {
        self.campaigns
            .get_mut(id)
            .filter(|c| c.owner == owner)
            .ok_or_else(|| "campaign unavailable to caller".into())
    }

    /// Enqueue the owner’s selected dry-run sample.
    pub fn sample(&mut self, id: &str, owner: &str, now: i64) -> Result<()> {
        let campaign = self.owned(id, owner)?;
        if campaign.state != CampaignState::Created {
            return Err("campaign must be newly created".into());
        }
        campaign.state = CampaignState::Sampling;
        self.add_targets(id, true, now)
    }

    /// Bind the current sample digest to approval and enqueue the remaining work.
    pub fn approve(&mut self, id: &str, owner: &str, digest: &str, now: i64) -> Result<()> {
        let campaign = self.owned(id, owner)?;
        if campaign.state != CampaignState::AwaitingApproval
            || campaign.sample_digest.as_deref() != Some(digest)
        {
            return Err("approval must reference the current verified sample".into());
        }
        campaign.approved_digest = Some(digest.into());
        campaign.state = CampaignState::Active;
        self.add_targets(id, false, now)
    }

    fn add_targets(&mut self, id: &str, sample: bool, now: i64) -> Result<()> {
        let campaign = &self.campaigns[id];
        for target in &campaign.spec.targets {
            if sample && !campaign.spec.sample.contains(&target.repository) {
                continue;
            }
            let mut job = Job::new(
                identifier()?,
                campaign.owner.clone(),
                target.clone(),
                campaign.spec.task.clone(),
                campaign.spec.category.clone(),
                now,
            );
            job.campaign = Some(id.into());
            job.sample = sample;
            self.jobs.insert(job.id.clone(), job);
        }
        Ok(())
    }

    /// Stop dispatching and publishing work for an owned campaign.
    pub fn halt(&mut self, id: &str, owner: &str) -> Result<()> {
        let campaign = self.owned(id, owner)?;
        if matches!(campaign.state, CampaignState::Completed | CampaignState::Halted) {
            return Err("campaign already ended".into());
        }
        self.stop(id, "stopped by campaign owner");
        Ok(())
    }

    fn stop(&mut self, id: &str, reason: &str) {
        let campaign = self.campaigns.get_mut(id).expect("known campaign");
        campaign.state = CampaignState::Halted;
        campaign.halt_reason = Some(reason.into());
        for job in self
            .jobs
            .values_mut()
            .filter(|j| j.campaign.as_deref() == Some(id))
        {
            if job.lease.is_none() && matches!(job.work(), Some(Work::Execute | Work::Publish)) {
                if job.draft.is_some() {
                    job.state = State::Review;
                    job.reason = Some(reason.into());
                } else if job.publication.is_none() {
                    job.state = State::Cancelled;
                    job.reason = Some(reason.into());
                }
            }
        }
    }

    /// Managed execution attempts a campaign has used.
    pub fn used(&self, id: &str) -> u32 {
        self.jobs
            .values()
            .filter(|j| j.campaign.as_deref() == Some(id))
            .map(|j| j.attempts)
            .sum()
    }

    fn spent(&self, id: &str) -> bool {
        self.used(id) >= self.campaigns[id].spec.budget
    }

    /// Tell the executor whether a job is under a halted campaign.
    pub fn halted(&self, job: &Job) -> bool {
        job.campaign
            .as_ref()
            .is_some_and(|id| self.campaigns[id].state == CampaignState::Halted)
    }

    /// Compute eligible failure and rejection denominators.
    pub fn outcomes(&self, id: &str) -> Outcomes {
        let mut outcomes = Outcomes::default();
        for job in self
            .jobs
            .values()
            .filter(|j| j.campaign.as_deref() == Some(id) && !j.sample)
        {
            *outcomes
                .states
                .entry(serde_json::to_value(job.state).unwrap().as_str().unwrap().into())
                .or_default() += 1;
            if matches!(
                job.state,
                State::Failed
                    | State::NoChange
                    | State::Ready
                    | State::Review
                    | State::Closed
                    | State::Accepted
                    | State::Rejected
                    | State::Withdrawn
            ) {
                outcomes.executed += 1;
            }
            if job.state == State::Failed {
                outcomes.failures += 1;
            }
            if matches!(job.state, State::Accepted | State::Rejected) {
                outcomes.reviewed += 1;
            }
            if job.state == State::Rejected {
                outcomes.rejections += 1;
            }
        }
        outcomes
    }

    /// Evaluate sample completion, campaign completion, and both halt rules.
    pub fn refresh(&mut self, id: &str) -> Result<()> {
        let campaign = &self.campaigns[id];
        if matches!(campaign.state, CampaignState::Sampling | CampaignState::Active)
            && self.spent(id)
            && self.jobs.values().any(|j| {
                j.campaign.as_deref() == Some(id) && j.lease.is_none() && j.work() == Some(Work::Execute)
            })
        {
            self.stop(id, "run budget exhausted");
            return Ok(());
        }
        if campaign.state == CampaignState::Sampling {
            let sample: Vec<_> = self
                .jobs
                .values()
                .filter(|j| j.campaign.as_deref() == Some(id) && j.sample)
                .collect();
            if sample
                .iter()
                .any(|j| matches!(j.state, State::Failed | State::Blocked | State::Cancelled))
            {
                self.stop(id, "sample did not verify");
            } else if !sample.is_empty()
                && sample
                    .iter()
                    .all(|j| matches!(j.state, State::Verified | State::NoChange))
            {
                let digest =
                    blake3::hash(&serde_json::to_vec(&(&campaign.spec, sample)).map_err(|e| e.to_string())?);
                let campaign = self.campaigns.get_mut(id).expect("known campaign");
                campaign.sample_digest = Some(digest.to_hex().to_string());
                campaign.state = CampaignState::AwaitingApproval;
            }
        } else if campaign.state == CampaignState::Active {
            let outcomes = self.outcomes(id);
            if campaign
                .spec
                .failure
                .exceeded(outcomes.failures, outcomes.executed)
            {
                self.stop(id, "failure threshold exceeded");
            } else if campaign
                .spec
                .rejection
                .exceeded(outcomes.rejections, outcomes.reviewed)
            {
                self.stop(id, "rejection threshold exceeded");
            } else if self
                .jobs
                .values()
                .filter(|j| j.campaign.as_deref() == Some(id) && !j.sample)
                .all(|j| j.work().is_none() && j.state != State::Closed)
            {
                self.campaigns.get_mut(id).expect("known campaign").state = CampaignState::Completed;
            }
        }
        Ok(())
    }

    /// Recover leases after the prior executor has lost ownership.
    pub fn recover(&mut self) {
        for job in self.jobs.values_mut() {
            if job.lease.take().is_some() && job.work() == Some(Work::Publish) {
                job.state = State::Unresolved;
            }
        }
        let halted: Vec<_> = self
            .campaigns
            .iter()
            .filter(|(_, c)| c.state == CampaignState::Halted)
            .map(|(id, c)| (id.clone(), c.halt_reason.clone().unwrap_or_default()))
            .collect();
        for (id, reason) in halted {
            self.stop(&id, &reason);
        }
    }

    /// Lease and capacity reservations are committed together. A job awaiting CI or review
    /// consumes no compute slot, and a team publication reservation survives a lost host reply.
    pub fn claim(&mut self, limits: Limits, now: i64) -> Result<Option<(Job, Work)>> {
        let active = self
            .jobs
            .values()
            .filter(|j| j.lease.is_some() && j.work() == Some(Work::Execute))
            .count();
        let choice = self
            .jobs
            .values()
            .filter_map(|job| {
                let work = job.work()?;
                if job.ready > now
                    || job.lease.is_some()
                    || (self.halted(job)
                        && !matches!(work, Work::Review | Work::Reconcile)
                        && !(work == Work::Publish && job.publication.is_some()))
                    || (work == Work::Execute && active >= limits.concurrent)
                    || (work == Work::Execute && job.campaign.as_deref().is_some_and(|id| self.spent(id)))
                    || self.jobs.values().any(|other| {
                        other.target.repository == job.target.repository && other.lease.is_some()
                    })
                    || (work == Work::Publish
                        && (job.publication.is_none() || job.draft.is_some())
                        && !self.publication_capacity(job, limits, now))
                {
                    return None;
                }
                let priority = job
                    .campaign
                    .as_ref()
                    .map_or(i64::MAX, |id| i64::from(self.campaigns[id].spec.priority));
                Some((job, work, priority))
            })
            .min_by_key(|(job, _, priority)| (std::cmp::Reverse(*priority), job.created, &job.id))
            .map(|(job, work, _)| (job.id.clone(), work));
        let Some((id, work)) = choice else { return Ok(None) };
        let job = self.jobs.get_mut(&id).expect("selected job exists");
        job.lease = Some(identifier()?);
        if work == Work::Execute {
            job.attempts += 1;
        }
        if work == Work::Publish && job.publication.is_none() {
            job.publication = Some(now);
        }
        Ok(Some((job.clone(), work)))
    }

    fn publication_capacity(&self, job: &Job, limits: Limits, now: i64) -> bool {
        let active = |other: &&Job| {
            other.id != job.id
                && (matches!(other.state, State::Review | State::Unresolved)
                    || (matches!(other.work(), Some(Work::Execute | Work::Publish)) && other.draft.is_some())
                    || (other.state == State::Ready && other.publication.is_some()))
        };
        let teams = job.review_teams.iter().chain(std::iter::once(&job.target.team));
        teams.into_iter().all(|team| {
            let members = self.jobs.values().filter(|other| {
                other.id != job.id && (&other.target.team == team || other.review_teams.contains(team))
            });
            members.clone().filter(active).count() < limits.open_per_team
                && (job.draft.is_some()
                    || members
                        .filter(|other| other.publication.is_some_and(|t| t > now - 3600))
                        .count()
                        < limits.drafts_per_hour)
        }) && job.reviewers.iter().all(|reviewer| {
            self.jobs
                .values()
                .filter(active)
                .filter(|other| other.reviewers.contains(reviewer))
                .count()
                < limits.open_per_reviewer
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        concurrent: 2,
        open_per_team: 2,
        open_per_reviewer: 2,
        drafts_per_hour: 5,
    };

    fn spec(count: usize, priority: i32) -> CampaignSpec {
        CampaignSpec {
            category: "docs".into(),
            task: "Update the support URL".into(),
            targets: (0..count)
                .map(|i| Target {
                    repository: format!("acme/repo-{i:02}"),
                    base: format!("{i:040x}"),
                    team: "docs".into(),
                })
                .collect(),
            sample: BTreeSet::from(["acme/repo-00".into()]),
            failure: Threshold {
                percent: 20,
                minimum: 5,
            },
            rejection: Threshold {
                percent: 20,
                minimum: 5,
            },
            priority,
            budget: 100,
        }
    }

    fn approved(queue: &mut Queue, id: &str, count: usize, priority: i32) {
        queue
            .create(id.into(), "owner".into(), spec(count, priority))
            .unwrap();
        queue.sample(id, "owner", 10).unwrap();
        for job in queue
            .jobs
            .values_mut()
            .filter(|j| j.campaign.as_deref() == Some(id) && j.sample)
        {
            job.record(State::Verified, None, 10);
            job.evidence = Some("report".into());
        }
        queue.refresh(id).unwrap();
        let digest = queue.campaigns[id].sample_digest.clone().unwrap();
        assert!(queue.approve(id, "intruder", &digest, 10).is_err());
        assert!(queue.approve(id, "owner", "stale digest", 10).is_err());
        queue.approve(id, "owner", &digest, 10).unwrap();
    }

    #[test]
    fn completes_twenty_target_campaign_without_publishing_the_sample() {
        let mut queue = Queue::default();
        approved(&mut queue, "campaign", 20, 1);
        let mut drafts = BTreeSet::new();
        let mut timestamp = 10;
        for _ in 0..20 {
            let (job, work) = queue.claim(LIMITS, timestamp).unwrap().unwrap();
            assert_eq!(work, Work::Execute);
            assert!(!job.sample);
            let current = queue.jobs.get_mut(&job.id).unwrap();
            current.record(State::Ready, None, timestamp);
            current.lease = None;
            let (_, work) = queue
                .claim(
                    Limits {
                        concurrent: 0,
                        ..LIMITS
                    },
                    timestamp,
                )
                .unwrap()
                .unwrap();
            assert_eq!(work, Work::Publish);
            assert!(drafts.insert(job.target.repository));
            let current = queue.jobs.get_mut(&job.id).unwrap();
            current.record(State::Accepted, None, timestamp);
            current.lease = None;
            queue.refresh("campaign").unwrap();
            timestamp += 3600;
        }
        assert_eq!(queue.campaigns["campaign"].state, CampaignState::Completed);
        assert_eq!(queue.outcomes("campaign").reviewed, 20);
        assert_eq!(drafts.len(), 20);
    }

    #[test]
    fn failure_and_rejection_independently_halt_above_threshold() {
        for (failure, ok, reason) in [
            (State::Failed, State::NoChange, "failure threshold exceeded"),
            (State::Rejected, State::Accepted, "rejection threshold exceeded"),
        ] {
            let mut queue = Queue::default();
            approved(&mut queue, "campaign", 12, 1);
            let live: Vec<_> = queue
                .jobs
                .values()
                .filter(|job| !job.sample)
                .map(|job| job.id.clone())
                .collect();
            for (index, id) in live[..5].iter().enumerate() {
                queue.jobs.get_mut(id).unwrap().state = if index == 0 { failure } else { ok };
                queue.refresh("campaign").unwrap();
                assert_eq!(queue.campaigns["campaign"].state, CampaignState::Active);
            }
            queue.jobs.get_mut(&live[5]).unwrap().state = failure;
            queue.refresh("campaign").unwrap();
            assert_eq!(queue.campaigns["campaign"].halt_reason.as_deref(), Some(reason));
            assert!(queue.claim(LIMITS, 11).unwrap().is_none());
        }
        assert!(
            !Threshold {
                percent: 20,
                minimum: 5
            }
            .exceeded(2, 4)
        );
    }

    #[test]
    fn spent_run_budget_stops_admission_and_halts_the_campaign() {
        let mut queue = Queue::default();
        let mut tight = spec(3, 1);
        tight.budget = 4; // one sample and three targets, with no room for a retry
        tight.failure = Threshold {
            percent: 100,
            minimum: 1,
        };
        tight.rejection = Threshold {
            percent: 100,
            minimum: 1,
        };
        queue.create("campaign".into(), "owner".into(), tight).unwrap();
        queue.sample("campaign", "owner", 10).unwrap();
        let (sample, _) = queue.claim(LIMITS, 10).unwrap().unwrap();
        let current = queue.jobs.get_mut(&sample.id).unwrap();
        current.record(State::Verified, None, 10);
        current.lease = None;
        queue.refresh("campaign").unwrap();
        let digest = queue.campaigns["campaign"].sample_digest.clone().unwrap();
        queue.approve("campaign", "owner", &digest, 10).unwrap();
        // The first target fails transiently and is retried: two attempts for one target.
        let (first, _) = queue.claim(LIMITS, 10).unwrap().unwrap();
        let current = queue.jobs.get_mut(&first.id).unwrap();
        assert!(current.retry("transient".into(), 10));
        current.lease = None;
        current.ready = 10;
        let no_publication = Limits {
            open_per_team: 0,
            ..LIMITS
        };
        for _ in 0..2 {
            let (job, work) = queue.claim(no_publication, 10).unwrap().unwrap();
            assert_eq!(work, Work::Execute);
            let current = queue.jobs.get_mut(&job.id).unwrap();
            current.record(State::Ready, None, 10);
            current.lease = None;
        }
        assert_eq!(queue.used("campaign"), 4);
        assert!(
            queue
                .claim(
                    Limits {
                        open_per_team: 0,
                        ..LIMITS
                    },
                    10
                )
                .unwrap()
                .is_none(),
            "no execution beyond the budget"
        );
        queue.refresh("campaign").unwrap();
        assert_eq!(
            queue.campaigns["campaign"].halt_reason.as_deref(),
            Some("run budget exhausted")
        );
        assert!(
            queue
                .jobs
                .values()
                .filter(|j| !j.sample)
                .any(|j| j.state == State::Cancelled)
        );
    }

    #[test]
    fn prioritizes_batches_and_reserves_compute_across_campaigns() {
        let mut tenant = Queue::default();
        let mut other_tenant = Queue::default();
        approved(&mut tenant, "low", 6, 1);
        approved(&mut tenant, "high", 6, 2);
        approved(&mut other_tenant, "other", 6, 1);
        let (first, _) = tenant.claim(LIMITS, 10).unwrap().unwrap();
        let (second, _) = tenant.claim(LIMITS, 10).unwrap().unwrap();
        assert_eq!(first.campaign.as_deref(), Some("high"));
        assert_ne!(first.target.repository, second.target.repository);
        assert!(tenant.claim(LIMITS, 10).unwrap().is_none());
        assert!(other_tenant.claim(LIMITS, 10).unwrap().is_some());
        let finished = tenant.jobs.get_mut(&first.id).unwrap();
        finished.state = State::Review;
        finished.ready = 100;
        finished.lease = None;
        assert_eq!(tenant.claim(LIMITS, 10).unwrap().unwrap().1, Work::Execute);
    }

    #[test]
    fn reserves_each_code_owner_team_and_reviewer_across_repositories() {
        let mut queue = Queue::default();
        for (id, repo, team) in [("one", "acme/a", "a"), ("two", "acme/b", "b")] {
            let mut job = Job::new(
                id.into(),
                "owner".into(),
                Target {
                    repository: repo.into(),
                    base: "base".into(),
                    team: team.into(),
                },
                "Update README".into(),
                "docs".into(),
                10,
            );
            job.state = State::Ready;
            job.review_teams.insert("shared".into());
            job.reviewers.insert("reviewer".into());
            queue.enqueue(id.into(), job);
        }
        let limits = Limits {
            open_per_team: 1,
            ..LIMITS
        };
        let first = queue.claim(limits, 10).unwrap().unwrap().0;
        assert!(queue.claim(limits, 10).unwrap().is_none(), "shared team quota");
        let limits = Limits {
            open_per_reviewer: 1,
            ..LIMITS
        };
        assert!(
            queue.claim(limits, 10).unwrap().is_none(),
            "shared reviewer quota"
        );
        let finished = queue.jobs.get_mut(&first.id).unwrap();
        finished.state = State::Accepted;
        finished.lease = None;
        assert!(queue.claim(limits, 10).unwrap().is_some());
    }

    #[test]
    fn interrupted_publication_recovers_read_only_and_keeps_its_team_slot() {
        let mut queue = Queue::default();
        approved(&mut queue, "campaign", 6, 1);
        let (job, _) = queue.claim(LIMITS, 10).unwrap().unwrap();
        let current = queue.jobs.get_mut(&job.id).unwrap();
        current.state = State::Ready;
        current.lease = None;
        let limits = Limits {
            concurrent: 0,
            open_per_team: 1,
            ..LIMITS
        };
        let (published, work) = queue.claim(limits, 10).unwrap().unwrap();
        assert_eq!(work, Work::Publish);
        assert!(published.publication.is_some());
        queue.recover();
        queue.halt("campaign", "owner").unwrap();
        let (reconciled, work) = queue.claim(limits, 11).unwrap().unwrap();
        assert_eq!((reconciled.id, work), (job.id, Work::Reconcile));
        assert!(queue.claim(limits, 11).unwrap().is_none());
    }
}
