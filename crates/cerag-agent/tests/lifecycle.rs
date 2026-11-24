//! Candidate and lifecycle admission tests.

use cerag_agent::run::{Candidate, Event, Run, State, Stop};

#[test]
fn only_the_current_reviewed_candidate_can_be_proposed() {
    let mut run = Run::new("base".into());
    let first = Candidate::new("base", "first");
    let second = Candidate::new("base", "second");
    assert!(run.apply(&Event::Changed(first.clone())).is_err());
    for event in [Event::BeginPlan, Event::Planned { approval: true }] {
        run.apply(&event).unwrap();
    }
    assert!(run.apply(&Event::WorkspaceReady).is_err());
    for event in [
        Event::PlanApproved,
        Event::WorkspaceReady,
        Event::Changed(first.clone()),
        Event::Formatted(first.clone()),
        Event::Checked(first.clone()),
        Event::Reviewed(first.clone()),
        Event::Verified(first.clone()),
        Event::Changed(second.clone()),
    ] {
        run.apply(&event).unwrap();
    }
    assert!(
        run.apply(&Event::Proposed {
            candidate: first,
            ci: false
        })
        .is_err()
    );
    for event in [
        Event::Formatted(second.clone()),
        Event::Checked(second.clone()),
        Event::Reviewed(second.clone()),
        Event::Verified(second),
        Event::TargetMoved,
        Event::Rebased("new-base".into()),
    ] {
        run.apply(&event).unwrap();
    }
    assert_eq!(run.base(), "new-base");
    assert_eq!(run.state(), State::Edit);
    assert!(run.candidate().is_none());
    run.apply(&Event::Stopped(Stop::Blocked)).unwrap();
    assert!(run.apply(&Event::Resumed).is_err());
}
