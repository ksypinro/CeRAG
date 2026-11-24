//! YAML validation tests.

use cerag_agent::blueprint::{Blueprint, FIX_DEFECT, GENERAL_CHANGE};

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
