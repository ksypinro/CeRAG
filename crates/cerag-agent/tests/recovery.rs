//! Persistence and recovery tests.

mod support;

use cerag_agent::record::{AcceptanceStatus, Entry, Journal};
use cerag_agent::run::{Event, State};
use std::io::Write;

#[test]
fn reopens_complete_records_and_recovers_torn_tail() {
    let dir = tempfile::tempdir().unwrap();
    let mut log = Journal::create(dir.path(), support::manifest()).unwrap();
    log.transition(Event::BeginPlan, "pinned intake").unwrap();
    let plan = log.store(b"plan evidence").unwrap();
    log.commit(vec![
        Entry::Artifact {
            kind: "plan".into(),
            content: plan.clone(),
        },
        Entry::Acceptance {
            id: "fix".into(),
            status: AcceptanceStatus::InProgress,
        },
        Entry::Transition {
            event: Event::Planned { approval: false },
            reason: "valid plan".into(),
        },
    ])
    .unwrap();
    let bundle = log.dir().to_owned();
    assert!(Journal::open(&bundle).is_err());
    assert!(
        log.commit(vec![Entry::Acceptance {
            id: "new-item".into(),
            status: AcceptanceStatus::Complete
        }])
        .is_err()
    );
    drop(log);
    let path = bundle.join("run.jsonl");
    std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(b"{\"v\":")
        .unwrap();
    let inspected = Journal::inspect(&bundle).unwrap();
    assert_eq!(inspected.run().state(), State::PrepareWorkspace);
    assert!(std::fs::read(&path).unwrap().ends_with(b"{\"v\":"));
    drop(inspected);
    let log = Journal::open(&bundle).unwrap();
    assert_eq!(log.run().state(), State::PrepareWorkspace);
    assert_eq!(log.entries().len(), 4);
    assert_eq!(log.load(&plan).unwrap(), b"plan evidence");
    assert!(std::fs::read(path).unwrap().ends_with(b"\n"));
    drop(log);
    std::fs::remove_file(bundle.join("blobs").join(plan.digest())).unwrap();
    assert!(Journal::open(&bundle).is_err());
}
