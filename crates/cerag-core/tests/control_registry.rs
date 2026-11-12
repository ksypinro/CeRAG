//! Checks `docs/security/controls.yaml` against the requirements, the threat model and the phase
//! status (BP-03, SEC-016, SEC-081).

use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    controls: Vec<Control>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    id: String,
    title: String,
    requirements: Vec<String>,
    kind: String,
    mechanism: String,
    phase: String,
    status: String,
    test: Option<String>,
    abuse_cases: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PhaseStatus {
    exited: Vec<ExitedPhase>,
}

#[derive(Debug, Deserialize)]
struct ExitedPhase {
    phase: String,
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo().join(rel)).unwrap_or_else(|e| panic!("cannot read {rel}: {e}"))
}

/// Requirement IDs defined in requirement.md: `**AREA-nnn (Pn...` lines and red-team table rows.
fn defined_requirements() -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for line in read("requirement.md").lines() {
        let rest = line.strip_prefix("**").or_else(|| line.strip_prefix("| **"));
        if let Some(rest) = rest {
            let id: String = rest
                .chars()
                .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '-')
                .collect();
            let mut parts = id.splitn(2, '-');
            if let (Some(area), Some(num)) = (parts.next(), parts.next())
                && (3..=4).contains(&area.len())
                && num.len() == 3
                && num.chars().all(|c| c.is_ascii_digit())
            {
                ids.insert(id);
            }
        }
    }
    ids
}

fn ids_with_prefix(text: &str, prefix: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while let Some(pos) = text[i..].find(prefix) {
        let start = i + pos;
        let digits: String = text[start + prefix.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let before_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        if digits.len() == 2 && before_ok {
            out.insert(format!("{prefix}{digits}"));
        }
        i = start + prefix.len();
    }
    out
}

#[test]
fn control_registry_is_consistent() {
    let reg: Registry = serde_norway::from_str(&read("docs/security/controls.yaml")).unwrap();
    let status: PhaseStatus = serde_norway::from_str(&read("docs/phase-status.yaml")).unwrap();
    let exited: BTreeSet<String> = status.exited.into_iter().map(|p| p.phase).collect();
    let requirements = defined_requirements();
    assert!(
        requirements.len() > 600,
        "requirement parsing found only {}",
        requirements.len()
    );
    let threat_model = read("docs/security/threat-model.md");
    let abuse_cases = ids_with_prefix(&threat_model, "AC-");

    let mut problems = Vec::new();
    let mut seen = BTreeMap::new();
    for c in &reg.controls {
        let p = |m: String| format!("{}: {m}", c.id);
        if seen.insert(c.id.clone(), ()).is_some() {
            problems.push(p("duplicate id".into()));
        }
        if !(c.id.len() == 4 && c.id.starts_with("C-") && c.id[2..].chars().all(|ch| ch.is_ascii_digit())) {
            problems.push(p("id must look like C-nn".into()));
        }
        if c.title.trim().is_empty() {
            problems.push(p("empty title".into()));
        }
        if c.requirements.is_empty() {
            problems.push(p("no requirements".into()));
        }
        for r in &c.requirements {
            if !requirements.contains(r) {
                problems.push(p(format!("unknown requirement {r}")));
            }
        }
        match (c.kind.as_str(), c.mechanism.as_str()) {
            ("preventive", "deterministic" | "isolation" | "process") | ("detective", _) => {}
            ("preventive", m) => problems.push(p(format!("a {m} mechanism cannot be preventive (SEC-081)"))),
            (k, _) => problems.push(p(format!("unknown kind {k}"))),
        }
        if !["deterministic", "isolation", "process", "model", "heuristic"].contains(&c.mechanism.as_str()) {
            problems.push(p(format!("unknown mechanism {}", c.mechanism)));
        }
        let phase_ok = c.phase.len() == 5
            && c.phase.starts_with("BP-")
            && c.phase[3..].parse::<u32>().is_ok_and(|n| (1..=56).contains(&n));
        if !phase_ok {
            problems.push(p(format!("unknown phase {}", c.phase)));
        }
        for ac in &c.abuse_cases {
            if !abuse_cases.contains(ac) {
                problems.push(p(format!("abuse case {ac} is not in the threat model")));
            }
        }
        match c.status.as_str() {
            "implemented" => match &c.test {
                None => problems.push(p("implemented controls must name a test".into())),
                Some(t) => match t.split_once("::") {
                    None => problems.push(p(format!("test `{t}` must be <path>::<identifier>"))),
                    Some((path, ident)) => match std::fs::read_to_string(repo().join(path)) {
                        Err(_) => problems.push(p(format!("test file {path} does not exist"))),
                        Ok(body) if !body.contains(ident) => {
                            problems.push(p(format!("{path} does not contain `{ident}`")))
                        }
                        Ok(_) => {}
                    },
                },
            },
            "planned" => {
                if exited.contains(&c.phase) {
                    problems.push(p(format!(
                        "{} has exited, so this control must be implemented with a test",
                        c.phase
                    )));
                }
            }
            s => problems.push(p(format!("unknown status {s}"))),
        }
    }

    for id in ids_with_prefix(&threat_model, "C-") {
        if !seen.contains_key(&id) {
            problems.push(format!(
                "threat model refers to {id}, which is not in the registry"
            ));
        }
    }
    for ac in &abuse_cases {
        if !reg.controls.iter().any(|c| c.abuse_cases.contains(ac)) {
            problems.push(format!("abuse case {ac} has no control in the registry"));
        }
    }

    assert!(
        problems.is_empty(),
        "control registry problems:\n{}",
        problems.join("\n")
    );
}
