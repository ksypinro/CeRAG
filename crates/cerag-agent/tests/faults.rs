//! Failure and stop paths in the lifecycle.

mod support;

use cerag_agent::budget::{self, Dimension};
use cerag_agent::record::Journal;
use cerag_agent::run::{Candidate, Event, State, Stop};

#[test]
fn cancel_resume_and_failing_verifier_do_not_authorize_proposal() {
    let tmp = tempfile::tempdir().unwrap();
    let mut journal = Journal::create(tmp.path(), support::manifest()).unwrap();
    let candidate = Candidate::new("base", "patch");
    for event in [
        Event::BeginPlan,
        Event::Planned { approval: false },
        Event::WorkspaceReady,
        Event::Changed(candidate.clone()),
        Event::Formatted(candidate.clone()),
        Event::Checked(candidate.clone()),
        Event::Reviewed(candidate.clone()),
    ] {
        journal.transition(event, "fixture").unwrap();
    }
    journal
        .transition(Event::Failed("verifier diagnostic".into()), "failing verifier")
        .unwrap();
    assert_eq!(journal.run().state(), State::Diagnose);
    assert!(
        journal
            .transition(Event::Proposed { candidate, ci: false }, "attempted bypass")
            .is_err()
    );
    Journal::request_cancel(journal.dir()).unwrap();
    assert!(budget::observe_cancel(&mut journal).is_err());
    assert_eq!(journal.run().stop(), Some(&Stop::Cancelled));
    let dir = journal.dir().to_path_buf();
    drop(journal);
    let mut journal = Journal::open(&dir).unwrap();
    journal.clear_cancel().unwrap();
    journal.transition(Event::Resumed, "fixture resumed").unwrap();
    assert_eq!(journal.run().state(), State::Diagnose);
    assert_eq!(journal.run().failure(), Some("verifier diagnostic"));
}

#[test]
fn refuses_positive_cost_in_an_offline_run() {
    let tmp = tempfile::tempdir().unwrap();
    let mut journal = Journal::create(tmp.path(), support::manifest()).unwrap();
    let result = budget::reserve::<()>(
        &mut journal,
        &budget::offline_limits(),
        [(Dimension::MicroUsd, 1)].into(),
        |_, _| panic!("paid effect reached"),
    );
    assert!(result.is_err());
    assert_eq!(journal.run().stop(), Some(&Stop::Budget("micro_usd".into())));
}
