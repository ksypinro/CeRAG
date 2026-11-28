//! YAML validation tests.

use cerag_agent::blueprint::{
    Action, Blueprint, FIX_DEFECT, FIX_DEFECT_V2, GENERAL_CHANGE, GENERAL_CHANGE_V2,
};

#[test]
fn every_blueprint_requires_the_whole_candidate_path() {
    for yaml in [FIX_DEFECT, GENERAL_CHANGE] {
        assert!(Blueprint::parse(yaml).is_ok());
        for operation in ["do: format", "do: check,", "do: verify,", "output: self_review"] {
            let bypass = yaml
                .lines()
                .filter(|line| !line.contains(operation))
                .collect::<Vec<_>>()
                .join("\n");
            assert!(Blueprint::parse(&bypass).is_err(), "{operation}");
        }
        assert!(Blueprint::parse(&yaml.replace("on_fail: edit", "on_fail: propose")).is_err());
        assert!(Blueprint::parse(&yaml.replace("max_loops: 4", "max_loops: 0")).is_err());
        assert!(Blueprint::parse(&yaml.replace("tools: [workspace", "tools: [shell, workspace")).is_err());
    }
}

#[test]
fn version_two_requires_one_intent_repair() {
    for yaml in [FIX_DEFECT_V2, GENERAL_CHANGE_V2] {
        let blueprint = Blueprint::parse(yaml).unwrap();
        assert_eq!(blueprint.repair_limit(Action::Intent), Some(1));
        let missing = yaml
            .lines()
            .filter(|line| !line.contains("do: intent"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(Blueprint::parse(&missing).is_err());
        assert!(Blueprint::parse(&yaml.replace("max_loops: 1", "max_loops: 2")).is_err());
        assert!(Blueprint::parse(&yaml.replace("version: 2", "version: 1")).is_err());
    }
}
