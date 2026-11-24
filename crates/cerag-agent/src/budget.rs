//! Durable budget reservations and progress limits.

use crate::record::{Entry, Journal};
use crate::run::{Event, Stop};
use cerag_core::budget::{BudgetOverride, TaskClass, effective_budget};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A measured budget dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    /// Actions admitted by the controller.
    Steps,
    /// Calls at the managed tool boundary.
    ToolCalls,
    /// Tokens submitted to or received from the reference model.
    ModelTokens,
    /// Tokens in tool results.
    RetrievedTokens,
    /// Active elapsed milliseconds.
    WallMs,
    /// Cumulative sandbox command milliseconds.
    SandboxMs,
    /// Millionths of a US dollar.
    MicroUsd,
}

/// A sparse quantity by budget dimension.
pub type Usage = BTreeMap<Dimension, u64>;

/// Conservative local defaults based on the T6 contract.
pub fn offline_limits() -> Usage {
    let base = effective_budget(TaskClass::T6, &BudgetOverride::default()).expect("contract defaults");
    [
        (Dimension::Steps, 250),
        (Dimension::ToolCalls, base.tool_calls.into()),
        (Dimension::ModelTokens, 100_000),
        (Dimension::RetrievedTokens, base.retrieved_tokens),
        (Dimension::WallMs, base.wall_clock_s * 1000),
        (Dimension::SandboxMs, 900_000),
        (Dimension::MicroUsd, 0),
    ]
    .into()
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Accounting {
    usage: Usage,
    warnings: BTreeMap<Dimension, u64>,
    reservation: Option<Usage>,
}

impl Accounting {
    fn read(journal: &Journal) -> Result<Self, String> {
        journal
            .entries()
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Accounting(value) => {
                    Some(serde_json::from_value(value.clone()).map_err(|e| e.to_string()))
                }
                _ => None,
            })
            .unwrap_or_else(|| Ok(Self::default()))
    }

    fn entry(&self) -> Result<Entry, String> {
        serde_json::to_value(self)
            .map(Entry::Accounting)
            .map_err(|e| e.to_string())
    }
}

/// Current settled or provisionally charged usage.
pub fn usage(journal: &Journal) -> Result<Usage, String> {
    Ok(Accounting::read(journal)?.usage)
}

/// Returns the dimensions that reached the warning threshold.
pub fn warnings(journal: &Journal) -> Result<Usage, String> {
    Ok(Accounting::read(journal)?.warnings)
}

fn evaluate(
    journal: &mut Journal,
    accounting: &mut Accounting,
    limits: &Usage,
    enforce: bool,
) -> Result<(), String> {
    for (&dimension, &limit) in limits {
        let total = accounting.usage.get(&dimension).copied().unwrap_or(0);
        if limit > 0 && total >= limit - limit / 5 {
            accounting.warnings.entry(dimension).or_insert(total);
        }
        if enforce && total > 0 && total >= limit {
            let name = serde_json::to_value(dimension).expect("serializable dimension");
            let name = name.as_str().expect("dimension name").to_string();
            journal
                .commit(vec![
                    accounting.entry()?,
                    Entry::Transition {
                        event: Event::Stopped(Stop::Budget(name.clone())),
                        reason: format!("{name} reached {total} of {limit}"),
                    },
                ])
                .map_err(|e| e.to_string())?;
            return Err(format!("{name} exhausted at {total} of {limit}"));
        }
    }
    Ok(())
}

/// Charges an unresolved reservation after a crash and clears its in-flight flag.
pub fn recover(journal: &mut Journal, limits: &Usage) -> Result<(), String> {
    let mut accounting = Accounting::read(journal)?;
    if accounting.reservation.take().is_none() {
        return Ok(());
    }
    evaluate(journal, &mut accounting, limits, true)?;
    journal
        .commit(vec![accounting.entry()?])
        .map_err(|e| e.to_string())
}

/// Refuses cancelled runs, recording the stop before new work can start.
pub fn observe_cancel(journal: &mut Journal) -> Result<(), String> {
    if Journal::cancel_requested(journal.dir()) {
        if journal.run().state() != crate::run::State::Stopped {
            journal
                .transition(Event::Stopped(Stop::Cancelled), "operator cancellation")
                .map_err(|e| e.to_string())?;
        }
        return Err("run cancelled".into());
    }
    if journal.run().state() == crate::run::State::Stopped {
        return Err("run has stopped".into());
    }
    Ok(())
}

/// Reserves before an effect and commits measured usage afterward. An unresolved reservation
/// is conservatively charged in full on recovery. The service receives only its admitted limits.
pub fn reserve<T>(
    journal: &mut Journal,
    limits: &Usage,
    estimate: Usage,
    effect: impl FnOnce(&mut Journal, &Usage) -> (Result<T, String>, Usage, Vec<Entry>),
) -> Result<T, String> {
    observe_cancel(journal)?;
    let mut account = Accounting::read(journal)?;
    if account.reservation.is_some() {
        return Err("resolve the interrupted reservation first".into());
    }
    let mut charged = account.clone();
    for (&dimension, &amount) in &estimate {
        let limit = limits.get(&dimension).ok_or("unconfigured budget dimension")?;
        let used = charged.usage.entry(dimension).or_default();
        if *used > *limit || amount > limit - *used {
            let name = serde_json::to_value(dimension).expect("serializable dimension");
            let name = name.as_str().expect("dimension name").to_string();
            journal
                .transition(
                    Event::Stopped(Stop::Budget(name.clone())),
                    format!("{name} reservation of {amount} exceeds {used} of {limit}"),
                )
                .map_err(|e| e.to_string())?;
            return Err(format!("{name} budget exhausted"));
        }
        *used += amount;
    }
    charged.reservation = Some(estimate.clone());
    journal
        .commit(vec![charged.entry()?])
        .map_err(|e| e.to_string())?;
    let (outcome, actual, mut observations) = effect(journal, &estimate);
    for (&dimension, &amount) in &actual {
        let Some(upper) = estimate.get(&dimension) else {
            journal
                .transition(
                    Event::Stopped(Stop::Infrastructure),
                    "service used an unreserved resource",
                )
                .map_err(|e| e.to_string())?;
            return Err("unreserved resource usage".into());
        };
        if amount > *upper {
            journal
                .transition(
                    Event::Stopped(Stop::Infrastructure),
                    "service exceeded its resource reservation",
                )
                .map_err(|e| e.to_string())?;
            return Err("resource usage exceeded reservation".into());
        }
        *account.usage.entry(dimension).or_default() += amount;
    }
    evaluate(journal, &mut account, limits, false)?;
    observations.push(account.entry()?);
    journal.commit(observations).map_err(|e| e.to_string())?;
    if journal.run().state() != crate::run::State::Stopped {
        observe_cancel(journal)?;
        evaluate(journal, &mut account, limits, true)?;
    }
    outcome
}

/// Limits for the next operation after taking already charged usage into account.
pub fn remaining(journal: &Journal, limits: &Usage) -> Result<Usage, String> {
    let used = usage(journal)?;
    Ok(limits
        .iter()
        .map(|(&dim, &limit)| (dim, limit.saturating_sub(used.get(&dim).copied().unwrap_or(0))))
        .collect())
}

/// Performs one admitted model-visible tool call.
pub fn tool<T>(
    journal: &mut Journal,
    caps: &cerag_policy::capabilities::Capabilities,
    name: &str,
    args: &serde_json::Value,
    limits: &Usage,
    effect: impl FnOnce(cerag_policy::capabilities::Tool, serde_json::Value) -> Result<T, String>,
) -> Result<T, String> {
    reserve(
        journal,
        limits,
        [(Dimension::Steps, 1), (Dimension::ToolCalls, 1)].into(),
        |_, charged| {
            (
                crate::dispatch::dispatch(caps, name, args, effect),
                charged.clone(),
                Vec::new(),
            )
        },
    )
}

/// Persisted loop detector. Check stages keep independent comparable progress histories.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Progress {
    stages: BTreeMap<String, Iterations>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Iterations {
    fewest: Option<usize>,
    stale: u32,
    repeats: BTreeMap<String, u32>,
}

/// What may happen after diagnosis.
#[derive(Debug, PartialEq, Eq)]
pub enum Repair {
    /// Repair normally.
    Retry,
    /// Use a different permitted repair approach.
    ChangeApproach,
    /// Stop and report the diagnostic evidence.
    Escalate,
}

impl Progress {
    /// Records normalized diagnostics and compares only like-for-like check stages.
    pub fn failure(&mut self, stage: &str, signatures: &[String], repeat: u32, stale_limit: u32) -> Repair {
        let iterations = self.stages.entry(stage.into()).or_default();
        if iterations.fewest.is_none_or(|old| signatures.len() < old) {
            iterations.fewest = Some(signatures.len());
            iterations.stale = 0;
        } else {
            iterations.stale = iterations.stale.saturating_add(1);
        }
        let mut changed = false;
        for signature in signatures.iter().collect::<std::collections::BTreeSet<_>>() {
            let count = iterations.repeats.entry(signature.clone()).or_default();
            *count = count.saturating_add(1);
            changed |= *count >= repeat;
        }
        if iterations.stale >= stale_limit {
            Repair::Escalate
        } else if changed {
            Repair::ChangeApproach
        } else {
            Repair::Retry
        }
    }

    /// Hashes the check identity and its trimmed, workspace-independent diagnostic lines.
    pub fn signature(check: &str, excerpt: &str, workspace: &str) -> String {
        let normalized = excerpt.lines().map(str::trim).collect::<Vec<_>>().join("\n");
        let normalized = if workspace.is_empty() {
            normalized
        } else {
            normalized.replace(workspace, "<workspace>")
        };
        blake3::hash(format!("{check}\n{normalized}").as_bytes())
            .to_hex()
            .to_string()
    }
}
