//! Operating the pipeline (BP-25): alarms, freshness checks, canaries, the audit sampler, poison
//! commits, pause and quotas.
//!
//! State lives in the catalogue's repository settings, so the CLI and every pipeline replica see the
//! same: `paused` (with its reason), `poison:<commit>`, `canary:<name>` (the canary as JSON) and
//! `canary-status:<name>` (its last outcome).

use crate::pipeline::Pipeline;
use cerag_cas::SegmentStore;
use cerag_catalog::canary::{self, Canary};
use cerag_catalog::freshness::{self, Transition, Watermark};
use cerag_connectors::RepoName;
use serde::{Deserialize, Serialize};
use std::sync::Mutex;
use std::sync::atomic::Ordering;

/// Setting: the repository is paused; the value is the reason.
pub const PAUSED: &str = "paused";
/// Setting prefix: a commit that failed every attempt.
pub const POISON: &str = "poison:";
/// Setting prefix: a canary.
pub const CANARY: &str = "canary:";
/// Setting prefix: a canary's last outcome.
pub const CANARY_STATUS: &str = "canary-status:";

/// Something an operator must look at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alarm {
    /// `freshness`, `canary`, `poison`, `audit` or `quota`.
    pub kind: String,
    /// Repository.
    pub repo: String,
    /// Ref, when one.
    pub ref_name: Option<String>,
    /// A recovery rather than a new problem.
    pub recovered: bool,
    /// Details.
    pub detail: serde_json::Value,
}

/// Where alarms go.
pub trait Alarms: Send + Sync {
    /// Raises one.
    fn raise(&self, a: &Alarm);
}

/// Alarms as structured log lines (`cerag::alerts`), which the log pipeline routes to on-call.
#[derive(Debug, Default)]
pub struct LogAlarms;

impl Alarms for LogAlarms {
    fn raise(&self, a: &Alarm) {
        let detail = a.detail.to_string();
        if a.recovered {
            tracing::info!(target: "cerag::alerts", kind = %a.kind, repo = %a.repo, ref_name = ?a.ref_name,
                detail = %detail, "recovered");
        } else {
            tracing::warn!(target: "cerag::alerts", kind = %a.kind, repo = %a.repo, ref_name = ?a.ref_name,
                detail = %detail, "alarm");
        }
    }
}

/// Alarms kept in memory (tests).
#[derive(Debug, Default)]
pub struct MemoryAlarms(pub Mutex<Vec<Alarm>>);

impl Alarms for MemoryAlarms {
    fn raise(&self, a: &Alarm) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).push(a.clone());
    }
}

impl MemoryAlarms {
    /// Alarms raised so far.
    pub fn all(&self) -> Vec<Alarm> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// A recorded poison commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Poison {
    /// Stage that failed.
    pub stage: String,
    /// Catalogue ref, when known.
    pub ref_name: Option<String>,
    /// The last error.
    pub error: String,
    /// When (Unix seconds).
    pub at: u64,
}

pub(crate) fn now() -> u64 {
    cerag_catalog::catalog::now()
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl<S: SegmentStore + 'static> Pipeline<S> {
    /// Sends alarms to `a` instead of the log.
    pub fn with_alarms(mut self, a: std::sync::Arc<dyn Alarms>) -> Self {
        self.alarms = a;
        self
    }

    /// Pauses indexing of a repository: index and overlay work waits (BP-25, NFR-062).
    pub fn pause(&self, repo: &str, reason: &str) -> Result<(), String> {
        self.catalog.put_meta(repo, PAUSED, reason).map_err(err)
    }

    /// Resumes a paused repository.
    pub fn resume(&self, repo: &str) -> Result<bool, String> {
        self.catalog.delete_meta(repo, PAUSED).map_err(err)
    }

    /// Records a commit whose index or overlay work failed every attempt (INC-054). Later work for it
    /// is skipped; newer commits are indexed as usual, so it never blocks publication.
    pub fn record_poison(&self, w: &crate::pipeline::Work, e: &str) {
        use crate::pipeline::Work;
        let (commit, ref_name) = match w {
            Work::Index { commit, ref_name, .. } => (commit.clone(), Some(ref_name.clone())),
            Work::Overlay { head, number, .. } => {
                (head.clone(), Some(cerag_catalog::pull_request_ref(*number)))
            }
            _ => return,
        };
        let repo = w.repo().catalog_name();
        let p = Poison {
            stage: w.stage().into(),
            ref_name: ref_name.clone(),
            error: e.lines().next().unwrap_or("").chars().take(300).collect(),
            at: now(),
        };
        if let Err(e) = self.catalog.put_meta(
            &repo,
            &format!("{POISON}{commit}"),
            &serde_json::to_string(&p).unwrap_or_default(),
        ) {
            tracing::error!(error = %e, "recording a poison commit");
        }
        self.stats
            .poisoned
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.alarms.raise(&Alarm {
            kind: "poison".into(),
            repo,
            ref_name,
            recovered: false,
            detail: serde_json::json!({ "commit": commit, "stage": p.stage, "error": p.error }),
        });
    }

    /// Whether a push to `repo` may be indexed under the repository quota.
    pub(crate) fn within_quota(&self, repo: &RepoName) -> Result<bool, String> {
        let Some(max) = self.opts.max_repos else {
            return Ok(true);
        };
        let repos = self.catalog.repos().map_err(err)?;
        let name = repo.catalog_name();
        if repos.contains(&name) || repos.len() < max {
            return Ok(true);
        }
        self.alarms.raise(&Alarm {
            kind: "quota".into(),
            repo: name,
            ref_name: None,
            recovered: false,
            detail: serde_json::json!({ "max_repos": max, "indexed": repos.len() }),
        });
        Ok(false)
    }

    /// The canaries of a repository.
    pub fn canaries(&self, repo: &str) -> Result<Vec<Canary>, String> {
        self.catalog
            .metas(repo, CANARY)
            .map_err(err)?
            .into_iter()
            .map(|(k, v)| serde_json::from_str(&v).map_err(|e| format!("{k}: {e}")))
            .collect()
    }

    /// Runs a repository's canaries against a generation; alarms on failures and on recoveries
    /// (INC-053). Returns the outcomes.
    pub fn run_canaries(&self, repo: &str, rec: &cerag_catalog::GenerationRecord) -> Vec<canary::Outcome> {
        let canaries = match self.canaries(repo) {
            Ok(c) => c,
            Err(e) => {
                tracing::warn!(repo = %repo, error = %e, "canaries unreadable");
                return Vec::new();
            }
        };
        let mut out = Vec::new();
        for c in canaries {
            let o = match canary::run(self.store.as_ref(), rec, &c) {
                Ok(o) => o,
                Err(e) => canary::Outcome {
                    name: c.name.clone(),
                    generation: rec.id.clone(),
                    passed: false,
                    missing: vec![format!("error: {e}")],
                },
            };
            let key = format!("{CANARY_STATUS}{}", c.name);
            let before: Option<canary::Outcome> = self
                .catalog
                .meta(repo, &key)
                .ok()
                .flatten()
                .and_then(|v| serde_json::from_str(&v).ok());
            let _ = self
                .catalog
                .put_meta(repo, &key, &serde_json::to_string(&o).unwrap_or_default());
            let was_passing = before.as_ref().is_none_or(|b| b.passed);
            cerag_telemetry::recorder::count(
                "canary.runs",
                &[("result", if o.passed { "pass" } else { "fail" })],
                1,
            );
            if !o.passed {
                self.stats
                    .canary_failures
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if o.passed != was_passing || !o.passed {
                self.alarms.raise(&Alarm {
                    kind: "canary".into(),
                    repo: repo.into(),
                    ref_name: Some("HEAD".into()),
                    recovered: o.passed,
                    detail: serde_json::json!({ "canary": o.name, "generation": o.generation, "missing": o.missing }),
                });
            }
            out.push(o);
        }
        out
    }

    /// Watermarks of a repository's refs, counting commits with its mirror (INC-050, INC-051).
    pub fn watermarks(&self, repo: &RepoName) -> Result<Vec<Watermark>, String> {
        let mirror = self.mirror(repo).ok();
        let count = |a: &str, b: &str| {
            mirror
                .as_ref()
                .and_then(|m| m.commits_between(a, b, 10_000).ok())
                .map(|v| v.len() as u64)
        };
        freshness::watermarks(
            self.catalog.as_ref(),
            &repo.catalog_name(),
            &self.opts.freshness,
            now(),
            &count,
        )
        .map_err(err)
    }

    /// Checks the freshness of `repos`; raises an alarm for each ref that got worse and a recovery for
    /// each that got better. Returns the changes.
    pub fn check_freshness(&self, repos: &[RepoName]) -> Vec<Transition> {
        let mut out = Vec::new();
        let mut worst = 0;
        for r in repos {
            match self.watermarks(r) {
                Ok(marks) => {
                    worst = marks
                        .iter()
                        .filter(|m| m.ref_name == "HEAD")
                        .map(|m| m.lag_secs)
                        .fold(worst, u64::max);
                    for t in self.monitor.observe(&marks) {
                        self.alarms.raise(&Alarm {
                            kind: "freshness".into(),
                            repo: t.repo.clone(),
                            ref_name: Some(t.ref_name.clone()),
                            recovered: !t.is_alarm(),
                            detail: serde_json::json!({ "from": t.from, "to": t.to, "lag_secs": t.lag_secs,
                                "lag_commits": t.lag_commits }),
                        });
                        out.push(t);
                    }
                }
                Err(e) => tracing::warn!(repo = %r, error = %e, "freshness check"),
            }
        }
        // The backpressure controller's lag signal (INC-082), and the freshness gauge (BP-27).
        self.lag_secs.store(worst, Ordering::Relaxed);
        cerag_telemetry::recorder::global().metrics.set(
            "index.lag_now_seconds",
            &[("layer", "lexical")],
            worst as f64,
        );
        out
    }

    /// Recomputes `files` sampled files of the repository's `HEAD` generation and compares them with
    /// the store (INC-052); alarms on any difference.
    pub fn audit_sample(
        &self,
        repo: &RepoName,
        files: usize,
        seed: u64,
    ) -> Result<cerag_catalog::sample::Audit, String> {
        let name = repo.catalog_name();
        let state = self
            .catalog
            .resolve(&name, "HEAD")
            .map_err(err)?
            .ok_or_else(|| format!("{name} has no HEAD generation"))?;
        let rec = self
            .catalog
            .generation(&state.generation)
            .map_err(err)?
            .ok_or("generation missing")?;
        let mirror = self.mirror(repo)?;
        let a = cerag_catalog::sample::audit(
            &mirror,
            self.store.as_ref(),
            &rec,
            files,
            seed,
            &self.opts.isolation,
        )
        .map_err(err)?;
        if !a.clean() {
            self.alarms.raise(&Alarm {
                kind: "audit".into(),
                repo: name,
                ref_name: Some("HEAD".into()),
                recovered: false,
                detail: serde_json::to_value(&a).unwrap_or_default(),
            });
        }
        Ok(a)
    }

    /// Checks freshness of `repos` every `every`, and samples `audit_files` files of one repository
    /// per round (rotating), until `stop` is set.
    pub fn watch_every(
        self: &std::sync::Arc<Self>,
        repos: Vec<RepoName>,
        every: std::time::Duration,
        audit_files: usize,
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        let me = self.clone();
        std::thread::spawn(move || {
            let mut round: u64 = 0;
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                me.check_freshness(&repos);
                if audit_files > 0 && !repos.is_empty() {
                    let r = &repos[(round as usize) % repos.len()];
                    if let Err(e) = me.audit_sample(r, audit_files, round) {
                        tracing::debug!(repo = %r, error = %e, "audit sample");
                    }
                }
                round += 1;
                let until = std::time::Instant::now() + every;
                while std::time::Instant::now() < until && !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        })
    }
}
