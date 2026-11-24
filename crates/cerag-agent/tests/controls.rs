//! Preventive controls exercised through dispatch.

use cerag_agent::dispatch::dispatch;
use cerag_core::budget::Autonomy;
use cerag_policy::capabilities::{Capabilities, Grant, Scope, Tool};
use serde_json::json;

#[test]
fn c26_delegation_can_only_reduce_authority() {
    let scope = Scope {
        tenant: "local".into(),
        repository: "repo".into(),
        reference: "pinned".into(),
        workspace: "ws-test".into(),
    };
    let task = Grant {
        tools: [Tool::Open, Tool::Edit, Tool::Workspace].into(),
        autonomy: Autonomy::A2,
    };
    let policy = task.clone();
    let root = Capabilities::root(scope, &task, &policy);
    let read = Grant {
        tools: [Tool::Open].into(),
        autonomy: Autonomy::A0,
    };
    let child = root
        .delegate(&read, &policy)
        .restrict_reads(["src/lib.rs".into()].into());
    let grandchild = child
        .delegate(&task, &policy)
        .restrict_reads(["src/lib.rs".into(), "other.rs".into()].into());
    assert_eq!(grandchild.visible().collect::<Vec<_>>(), [Tool::Open]);
    for (tool, args) in [
        ("cerag_edit", json!({})),
        ("cerag_open", json!({"path":"src/lib.rs","workspace":"elsewhere"})),
        ("open", json!({"path":"src/lib.rs","repo":"elsewhere"})),
        ("workspace", json!({"action":"discard"})),
        ("propose", json!({})),
        ("open", json!({"path":"other.rs"})),
    ] {
        assert!(
            dispatch::<()>(&grandchild, tool, &args, |_, _| panic!(
                "denied operation reached service"
            ))
            .is_err()
        );
    }
    assert!(
        dispatch(
            &grandchild,
            "cerag_open",
            &json!({"path":"src/lib.rs"}),
            |tool, args| {
                assert_eq!(tool, Tool::Open);
                assert_eq!(args["workspace"], "ws-test");
                Ok(())
            }
        )
        .is_ok()
    );
}

#[test]
fn c48_control_plane_enforces_budgets_and_stops() {
    use cerag_agent::budget::{Dimension, Progress, Repair, tool, warnings};
    use cerag_agent::record::Journal;
    use cerag_agent::run::Stop;

    let temp = tempfile::tempdir().unwrap();
    let mut journal = Journal::create(temp.path(), support::manifest()).unwrap();
    let scope = Scope {
        tenant: "local".into(),
        repository: "repo".into(),
        reference: "pinned".into(),
        workspace: "ws-test".into(),
    };
    let grant = Grant {
        tools: [Tool::Open].into(),
        autonomy: Autonomy::A2,
    };
    let caps = Capabilities::root(scope, &grant, &grant);
    let limits = [(Dimension::Steps, 10), (Dimension::ToolCalls, 5)].into();
    for index in 1..=4 {
        tool(
            &mut journal,
            &caps,
            "open",
            &json!({"path":"src/lib.rs"}),
            &limits,
            |_, _| Ok(()),
        )
        .unwrap();
        assert_eq!(
            warnings(&journal).unwrap().contains_key(&Dimension::ToolCalls),
            index == 4
        );
    }
    let path = journal.dir().to_path_buf();
    drop(journal);
    let mut journal = Journal::open(&path).unwrap();
    assert!(
        tool(
            &mut journal,
            &caps,
            "open",
            &json!({"path":"src/lib.rs"}),
            &limits,
            |_, _| Ok(())
        )
        .is_err()
    );
    assert_eq!(journal.run().stop(), Some(&Stop::Budget("tool_calls".into())));
    assert!(
        tool::<()>(
            &mut journal,
            &caps,
            "open",
            &json!({"path":"src/lib.rs"}),
            &limits,
            |_, _| panic!("exhausted budget reached service")
        )
        .is_err()
    );

    let mut progress = Progress::default();
    let failed = ["same-error".into()];
    assert_eq!(progress.failure("tests", &failed, 2, 3), Repair::Retry);
    assert_eq!(progress.failure("tests", &failed, 2, 3), Repair::ChangeApproach);
    assert_eq!(
        progress.failure("tests", &["other-error".into()], 2, 3),
        Repair::Retry
    );
    assert_eq!(progress.failure("tests", &failed, 2, 3), Repair::Escalate);
}

mod support;
