use cerag_agent::record::{Criterion, Manifest};
use cerag_agent::run::Mode;

pub fn manifest() -> Manifest {
    Manifest {
        id: "run-test".into(),
        mode: Mode::Reference,
        task: "Fix a fixture".into(),
        requester: "fixture".into(),
        repository: "/fixture".into(),
        scope: "local".into(),
        target: "main".into(),
        base: "base".into(),
        generation: None,
        models: vec!["recorded".into()],
        blueprint_hash: String::new(),
        configuration: serde_json::Value::Null,
        acceptance: vec![Criterion {
            id: "fix".into(),
            text: "Fixture works".into(),
        }],
    }
}
