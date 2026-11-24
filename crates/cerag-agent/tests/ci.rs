//! Candidate and restart checks for the two-round outer loop.

mod support;

use cerag_agent::ci::{self, ResultEvent};
use cerag_agent::record::Journal;
use cerag_agent::run::{Candidate, Event, Stop};

fn to_propose(log: &mut Journal, patch: &str) -> Candidate {
    let candidate = Candidate::new("base", patch);
    for event in [
        Event::Changed(candidate.clone()),
        Event::Formatted(candidate.clone()),
        Event::Checked(candidate.clone()),
        Event::Reviewed(candidate.clone()),
        Event::Verified(candidate.clone()),
    ] {
        log.transition(event, "fixture").unwrap();
    }
    candidate
}

#[test]
fn exactly_two_candidate_bound_rounds_survive_restart() {
    let temp = tempfile::tempdir().unwrap();
    let mut log = Journal::create(temp.path(), support::manifest()).unwrap();
    for event in [
        Event::BeginPlan,
        Event::Planned { approval: false },
        Event::WorkspaceReady,
    ] {
        log.transition(event, "fixture").unwrap();
    }
    let candidate = to_propose(&mut log, "first");
    let first = ci::propose(&mut log, candidate, "p1".into(), true, vec![])
        .unwrap()
        .unwrap();
    let mut event = ResultEvent {
        reservation: first,
        passed: false,
        excerpt: "first failure".into(),
    };
    let original = event.clone();
    event.reservation.round = 0;
    assert!(ci::ingest(&mut log, event).is_err());
    assert!(ci::ingest(&mut log, original.clone()).unwrap());
    assert!(!ci::ingest(&mut log, original).unwrap());
    let failure = log.run().failure().unwrap().into();
    log.transition(Event::Diagnosed(failure), "observed CI failure")
        .unwrap();
    let candidate = to_propose(&mut log, "second");
    let second = ci::propose(&mut log, candidate, "p2".into(), true, vec![])
        .unwrap()
        .unwrap();
    let path = log.dir().to_owned();
    drop(log);
    let mut log = Journal::open(&path).unwrap();
    assert_eq!(second.round, 2);
    assert!(!ci::has_remaining(&log).unwrap());
    let result = ResultEvent {
        reservation: second,
        passed: false,
        excerpt: "second failure".into(),
    };
    assert!(ci::ingest(&mut log, result).unwrap());
    assert_eq!(log.run().stop(), Some(&Stop::CiFailed));
}
