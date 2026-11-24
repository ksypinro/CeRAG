//! Candidate-bound CI reservations and results.

use crate::record::{Entry, Journal};
use crate::run::{Candidate, Event, State, Stop};
use serde::{Deserialize, Serialize};

/// Maximum host CI reservations per run.
pub const CI_ROUNDS: u32 = 2;

/// Valid CI round numbers.
pub fn valid_round(round: u32) -> bool {
    (1..=CI_ROUNDS).contains(&round)
}

/// Durable reservation identity supplied by the controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reservation {
    /// Managed run ID.
    pub run: String,
    /// One-based round.
    pub round: u32,
    /// Exact verified candidate.
    pub candidate: Candidate,
    /// Identity of the local proposal.
    pub proposal: String,
}

/// Result for exactly one reservation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResultEvent {
    /// The identity returned by the CI adapter.
    pub reservation: Reservation,
    /// Provider conclusion.
    pub passed: bool,
    /// Capped, redacted diagnostic excerpt.
    pub excerpt: String,
}

#[derive(Debug, Serialize, Deserialize)]
enum Observation {
    Reserved(Reservation),
    Completed(ResultEvent),
}

fn entry(observation: Observation) -> Result<Entry, String> {
    serde_json::to_value(observation)
        .map(Entry::Ci)
        .map_err(|e| e.to_string())
}

fn history(journal: &Journal) -> Result<Vec<Observation>, String> {
    journal
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::Ci(value) => Some(serde_json::from_value(value.clone()).map_err(|e| e.to_string())),
            _ => None,
        })
        .collect()
}

/// Outstanding reservation, when the run is waiting for a result.
pub fn pending(journal: &Journal) -> Result<Option<Reservation>, String> {
    if journal.run().state() != State::AwaitCi {
        return Ok(None);
    }
    Ok(match history(journal)?.pop() {
        Some(Observation::Reserved(reservation)) => Some(reservation),
        _ => None,
    })
}

/// Whether another round can be reserved in this run.
pub fn has_remaining(journal: &Journal) -> Result<bool, String> {
    Ok(history(journal)?
        .iter()
        .filter(|item| matches!(item, Observation::Reserved(_)))
        .count()
        < CI_ROUNDS as usize)
}

/// Most recent reservation, including rounds whose result has already arrived.
pub fn last_reservation(journal: &Journal) -> Result<Option<Reservation>, String> {
    Ok(history(journal)?.into_iter().rev().find_map(|item| match item {
        Observation::Reserved(reservation) => Some(reservation),
        Observation::Completed(_) => None,
    }))
}

/// Records the proposal transition and reserves its round before any CI adapter sees it.
pub fn propose(
    journal: &mut Journal,
    candidate: Candidate,
    proposal: String,
    ci: bool,
    mut artifacts: Vec<Entry>,
) -> Result<Option<Reservation>, String> {
    let reservation = if ci {
        let last = last_reservation(journal)?;
        let round = last.as_ref().map_or(1, |r| r.round.saturating_add(1));
        if !valid_round(round) || last.is_some_and(|r| r.candidate == candidate) {
            return Err("CI round exhausted or candidate unchanged".into());
        }
        Some(Reservation {
            run: journal.manifest().id.clone(),
            round,
            candidate: candidate.clone(),
            proposal,
        })
    } else {
        None
    };
    artifacts.push(Entry::Transition {
        event: Event::Proposed { candidate, ci },
        reason: "local proposal prepared".into(),
    });
    if let Some(r) = &reservation {
        artifacts.push(entry(Observation::Reserved(r.clone()))?);
    }
    journal.commit(artifacts).map_err(|e| e.to_string())?;
    Ok(reservation)
}

/// Accepts only the outstanding reservation. Exact redelivery is a no-op.
pub fn ingest(journal: &mut Journal, result: ResultEvent) -> Result<bool, String> {
    if !valid_round(result.reservation.round) || result.excerpt.len() > 8192 {
        return Err("invalid CI round or excerpt size".into());
    }
    let history = history(journal)?;
    if history
        .iter()
        .any(|item| matches!(item, Observation::Completed(old) if old == &result))
    {
        return Ok(false);
    }
    let last = history.last();
    if journal.run().state() != State::AwaitCi
        || !matches!(last, Some(Observation::Reserved(r)) if r == &result.reservation)
    {
        return Err("CI event does not match the outstanding reservation".into());
    }
    let mut entries = Vec::new();
    let event = if result.passed {
        Event::CiPassed
    } else if result.reservation.round < CI_ROUNDS {
        let evidence = journal
            .store(result.excerpt.as_bytes())
            .map_err(|e| e.to_string())?;
        let id = evidence.digest().into();
        entries.push(Entry::Artifact {
            kind: "ci_failure".into(),
            content: evidence,
        });
        Event::Failed(id)
    } else {
        Event::Stopped(Stop::CiFailed)
    };
    entries.push(Entry::Transition {
        event,
        reason: format!("CI round {} result", result.reservation.round),
    });
    entries.push(entry(Observation::Completed(result))?);
    journal.commit(entries).map_err(|e| e.to_string())?;
    Ok(true)
}
