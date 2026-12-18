//! Parallel candidates (CHG-097, BP-56): several candidate patches for one task, each verified on its
//! own fresh trees, and the winner chosen by verification results and differential tests (VER-100),
//! never by a model's opinion of its own work.
//!
//! 1. **Verify each.** Every candidate goes through [`crate::verify_with`] in a work directory of its
//!    own, from the same base: no candidate sees another's workspace.
//! 2. **Differential vote.** Among candidates that did not fail, the changed Python modules' functions
//!    are called with the same generated inputs on each patched tree ([`crate::differential`]). A
//!    candidate's *agreement* is how many other candidates behave exactly as it does on every input
//!    they share; behaviour most candidates converge on is more likely the intended one.
//! 3. **Rank.** Verdict (pass, then not verified, then fail); fewer failed blocking gates; new tests
//!    that fail on the base and pass with the patch; more agreement; fewer behavioural changes outside
//!    the plan's scope; fewer warnings; the smaller change; then the order given. The independent review
//!    (G12) and the uncertainty statement (G13) are left out of the ranking: they are a model's
//!    reading, not evidence from execution.
//!
//! The winner is the first ranked candidate if it passed; otherwise there is none.

use crate::differential::{self, Results};
use crate::gates::Input;
use crate::runner::Runner;
use crate::{GateId, Mode, Status, Verdict};
use serde::Serialize;
use std::collections::BTreeMap;

/// A candidate patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its name (`c1`, a workspace id).
    pub id: String,
    /// The patch, in Git's format.
    pub patch: String,
}

/// What verification said about one candidate, as the ranking reads it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Standing {
    /// The candidate.
    pub id: String,
    /// BLAKE3 of the patch.
    pub patch_blake3: String,
    /// Verdict.
    pub verdict: Verdict,
    /// Blocking gates that failed.
    pub blocking_failed: Vec<GateId>,
    /// Gates with warnings (G12 and G13 left out).
    pub warnings: usize,
    /// Gates that could not run.
    pub not_verified: usize,
    /// G5: new tests fail on the base and pass with the patch; `None` when there were none.
    pub new_tests: Option<bool>,
    /// Behavioural changes outside the plan's scope (G10).
    pub outside_scope: usize,
    /// Lines added and removed.
    pub changed_lines: usize,
    /// Other candidates that behave exactly as this one on every input they share.
    pub agreement: usize,
    /// Candidates this one behaves differently from, with one example each.
    pub disagrees_with: Vec<String>,
    /// The verification error, if verification itself could not run.
    pub error: Option<String>,
}

/// The selection.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Selection {
    /// The winner, if any candidate passed.
    pub winner: Option<String>,
    /// Every candidate, best first.
    pub ranked: Vec<Standing>,
    /// Why the winner won, or why there is none.
    pub reason: String,
}

fn verdict_rank(v: Verdict) -> u8 {
    match v {
        Verdict::Pass => 0,
        Verdict::NotVerified => 1,
        Verdict::Fail => 2,
    }
}

/// A candidate's standing from its report.
pub fn standing(id: &str, patch: &str, report: &crate::report::Report) -> Standing {
    let ranked = |g: GateId| !matches!(g, GateId::G12 | GateId::G13);
    let blocking_failed = report
        .gates
        .iter()
        .filter(|g| g.mode == Mode::Blocking && g.status == Status::Failed)
        .map(|g| g.gate)
        .collect();
    let warnings = report
        .gates
        .iter()
        .filter(|g| {
            ranked(g.gate)
                && (g.status == Status::Warning || (g.status == Status::Failed && g.mode != Mode::Blocking))
        })
        .count();
    let not_verified = report
        .gates
        .iter()
        .filter(|g| ranked(g.gate) && g.status == Status::NotVerified)
        .count();
    let new_tests = report
        .gates
        .iter()
        .find(|g| g.gate == GateId::G5)
        .and_then(|g| match g.status {
            Status::Passed => Some(true),
            Status::Failed => Some(false),
            _ => None,
        });
    let outside_scope = report
        .gates
        .iter()
        .filter(|g| g.gate == GateId::G10)
        .flat_map(|g| &g.findings)
        .filter(|f| f.rule == "G10-behaviour")
        .count();
    let changed_lines = patch
        .lines()
        .filter(|l| {
            (l.starts_with('+') && !l.starts_with("+++")) || (l.starts_with('-') && !l.starts_with("---"))
        })
        .count();
    Standing {
        id: id.into(),
        patch_blake3: blake3::hash(patch.as_bytes()).to_hex().to_string(),
        verdict: report.verdict,
        blocking_failed,
        warnings,
        not_verified,
        new_tests,
        outside_scope,
        changed_lines,
        agreement: 0,
        disagrees_with: Vec::new(),
        error: None,
    }
}

/// A standing for a candidate whose verification could not run at all.
fn failed_standing(id: &str, patch: &str, error: String) -> Standing {
    Standing {
        id: id.into(),
        patch_blake3: blake3::hash(patch.as_bytes()).to_hex().to_string(),
        verdict: Verdict::Fail,
        blocking_failed: Vec::new(),
        warnings: 0,
        not_verified: 0,
        new_tests: None,
        outside_scope: 0,
        changed_lines: 0,
        agreement: 0,
        disagrees_with: Vec::new(),
        error: Some(error),
    }
}

/// Behaviour of each candidate: results per changed module, from its own patched tree.
pub type Behaviour = BTreeMap<String, Results>;

/// Fills `agreement` and `disagrees_with` from each candidate's behaviour. Two candidates agree when
/// they share at least one (module, function, input) and no shared one gives a different output.
pub fn vote(standings: &mut [Standing], behaviour: &BTreeMap<String, Behaviour>) {
    let ids: Vec<String> = standings.iter().map(|s| s.id.clone()).collect();
    for s in standings.iter_mut() {
        let Some(mine) = behaviour.get(&s.id) else {
            continue;
        };
        for other in ids.iter().filter(|o| **o != s.id) {
            let Some(theirs) = behaviour.get(other) else {
                continue;
            };
            let mut shared = 0;
            let mut first_diff = None;
            for (module, a) in mine {
                let Some(b) = theirs.get(module) else { continue };
                for (f, rows) in a {
                    let Some(other_rows) = b.get(f) else { continue };
                    let outs: BTreeMap<&str, &str> =
                        other_rows.iter().map(|(i, o)| (i.as_str(), o.as_str())).collect();
                    for (input, out) in rows {
                        if let Some(o) = outs.get(input.as_str()) {
                            shared += 1;
                            if *o != out && first_diff.is_none() {
                                first_diff = Some(format!("{f}({input}): {out} here, {o} in {other}"));
                            }
                        }
                    }
                }
            }
            match first_diff {
                Some(d) => s.disagrees_with.push(d),
                None if shared > 0 => s.agreement += 1,
                None => {}
            }
        }
    }
}

/// Ranks standings, best first (see the module documentation for the order).
pub fn rank(mut standings: Vec<Standing>) -> Vec<Standing> {
    // A stable sort keeps the given order among equals.
    standings.sort_by(|a, b| {
        verdict_rank(a.verdict)
            .cmp(&verdict_rank(b.verdict))
            .then(a.blocking_failed.len().cmp(&b.blocking_failed.len()))
            .then(
                (a.new_tests == Some(true))
                    .cmp(&(b.new_tests == Some(true)))
                    .reverse(),
            )
            .then(b.agreement.cmp(&a.agreement))
            .then(a.outside_scope.cmp(&b.outside_scope))
            .then(a.warnings.cmp(&b.warnings))
            .then(a.not_verified.cmp(&b.not_verified))
            .then(a.changed_lines.cmp(&b.changed_lines))
    });
    standings
}

/// The selection from ranked standings.
pub fn decide(ranked: Vec<Standing>) -> Selection {
    let (winner, reason) = match ranked.first() {
        Some(s) if s.verdict == Verdict::Pass => {
            let runner_up = ranked.get(1);
            let why = match runner_up {
                None => "the only candidate, and it passed verification".to_string(),
                Some(r) if verdict_rank(r.verdict) > 0 => format!(
                    "passed verification; the next candidate's verdict was {:?}",
                    r.verdict
                ),
                Some(r) if s.new_tests == Some(true) && r.new_tests != Some(true) => {
                    "its new tests fail on the base and pass with it; the next candidate's do not".into()
                }
                Some(r) if s.agreement > r.agreement => format!(
                    "behaves as {} other candidate(s) do; the next agrees with {}",
                    s.agreement, r.agreement
                ),
                Some(r) if s.outside_scope < r.outside_scope => {
                    "fewer behavioural changes outside the plan's scope".into()
                }
                Some(r) if s.warnings < r.warnings => "fewer warnings".into(),
                Some(r) if s.changed_lines < r.changed_lines => "the smaller change of equals".into(),
                Some(_) => "equal on every check; the first given".into(),
            };
            (Some(s.id.clone()), why)
        }
        Some(_) => (None, "no candidate passed verification".to_string()),
        None => (None, "no candidates".to_string()),
    };
    Selection {
        winner,
        ranked,
        reason,
    }
}

/// Verifies every candidate from `input`'s base (each in `input.work/<id>`), runs the differential vote
/// among those that did not fail, and selects.
pub fn select(
    input: &Input,
    candidates: &[Candidate],
    runner: &mut dyn Runner,
    registry: &dyn crate::deps::Registry,
) -> Selection {
    let mut standings = Vec::new();
    for c in candidates {
        let mut i = input.clone();
        i.patch = c.patch.clone();
        i.work = input.work.join(&c.id);
        let _ = std::fs::create_dir_all(&i.work);
        standings.push(match crate::verify_with(&i, runner, registry) {
            Ok(r) => standing(&c.id, &c.patch, &r),
            Err(e) => failed_standing(&c.id, &c.patch, e),
        });
    }
    // The differential vote, over the union of changed modules of the candidates still standing.
    let alive: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| {
            standings
                .iter()
                .any(|s| s.id == c.id && s.verdict != Verdict::Fail)
        })
        .collect();
    if alive.len() >= 2 {
        let mut modules: Vec<String> = Vec::new();
        for c in &alive {
            for m in differential::changed_modules(&crate::patch::parse(&c.patch)) {
                if !modules.contains(&m) {
                    modules.push(m);
                }
            }
        }
        let mut behaviour: BTreeMap<String, Behaviour> = BTreeMap::new();
        for c in &alive {
            let root = input.work.join(&c.id).join("vote");
            let Ok(mut trees) = crate::trees::Trees::new(
                &input.repo,
                &input.base,
                &root,
                &c.patch,
                crate::patch::parse(&c.patch),
            ) else {
                continue;
            };
            let Ok(tree) = trees.make(crate::trees::Variant::Patched) else {
                continue;
            };
            let mut b = Behaviour::new();
            for m in &modules {
                if tree.join(m).exists()
                    && let Ok(r) = differential::run(runner, &tree, m, &[])
                {
                    b.insert(m.clone(), r);
                }
            }
            behaviour.insert(c.id.clone(), b);
            trees.cleanup();
        }
        vote(&mut standings, &behaviour);
    }
    decide(rank(standings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, verdict: Verdict) -> Standing {
        Standing {
            id: id.into(),
            patch_blake3: String::new(),
            verdict,
            blocking_failed: Vec::new(),
            warnings: 0,
            not_verified: 0,
            new_tests: Some(true),
            outside_scope: 0,
            changed_lines: 10,
            agreement: 0,
            disagrees_with: Vec::new(),
            error: None,
        }
    }

    #[test]
    fn verdict_then_tests_then_agreement_then_size() {
        let mut a = s("a", Verdict::Pass);
        a.changed_lines = 30;
        let mut b = s("b", Verdict::Pass);
        b.agreement = 1;
        let c = s("c", Verdict::Fail);
        let mut d = s("d", Verdict::Pass);
        d.new_tests = None;
        d.agreement = 3;
        let sel = decide(rank(vec![c, a, d, b]));
        let order: Vec<&str> = sel.ranked.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(order, ["b", "a", "d", "c"]);
        assert_eq!(sel.winner.as_deref(), Some("b"));
        assert!(sel.reason.contains("behaves as 1"), "{}", sel.reason);
        let none = decide(rank(vec![s("x", Verdict::NotVerified), s("y", Verdict::Fail)]));
        assert_eq!(none.winner, None);
    }

    #[test]
    fn agreement_counts_candidates_with_identical_shared_outputs() {
        let beh = |out: &str| -> Behaviour {
            let mut r = Results::new();
            r.insert(
                "f".into(),
                vec![("(1,)".into(), "1".into()), ("(0,)".into(), out.into())],
            );
            [("m.py".to_string(), r)].into_iter().collect()
        };
        let mut st = vec![
            s("a", Verdict::Pass),
            s("b", Verdict::Pass),
            s("c", Verdict::Pass),
        ];
        let behaviour: BTreeMap<String, Behaviour> = [
            ("a".to_string(), beh("None")),
            ("b".to_string(), beh("0")),
            ("c".to_string(), beh("None")),
        ]
        .into_iter()
        .collect();
        vote(&mut st, &behaviour);
        assert_eq!((st[0].agreement, st[1].agreement, st[2].agreement), (1, 0, 1));
        assert_eq!(st[1].disagrees_with.len(), 2);
        assert!(st[1].disagrees_with[0].contains("f((0,)): 0 here, None in a"));
    }
}
