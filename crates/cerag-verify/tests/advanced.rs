//! Advanced verification (BP-40): coverage, adequacy, differential behaviour, scope, review and the
//! uncertainty statement in every report (control C-43), with the host runner over a fixture.

use cerag_verify::corpus::{Lang, fixture};
use cerag_verify::gates::{Input, Services};
use cerag_verify::judges::Score;
use cerag_verify::runner::HostRunner;
use cerag_verify::uncertainty::Label;
use cerag_verify::{GateId, Kind, Mode, Status};
use std::path::Path;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// A feature: `safe_div` with a branch the new test never reaches, plus an unplanned change to
/// `is_even`'s behaviour that the existing tests do not catch.
fn feature_patch(repo: &Path) -> String {
    fixture(Lang::Python, repo);
    let m = std::fs::read_to_string(repo.join("mathx.py")).unwrap();
    let m = m.replace("    return n % 2 == 0\n", "    return n % 2 == 0 and n > 0\n");
    std::fs::write(
        repo.join("mathx.py"),
        format!("{m}\n\ndef safe_div(a, b):\n    if b == 0:\n        return None\n    return a / b\n"),
    )
    .unwrap();
    std::fs::write(repo.join("tests/test_div.py"), "import unittest\n\nfrom mathx import safe_div\n\n\nclass TestDiv(unittest.TestCase):\n    def test_div(self):\n        self.assertEqual(safe_div(4, 2), 2)\n").unwrap();
    git(repo, &["add", "-A"]);
    let p = git(repo, &["diff", "--cached", "HEAD"]);
    git(repo, &["reset", "-q", "--hard", "HEAD"]);
    p
}

fn input(repo: &Path, work: &Path, patch: String) -> Input {
    Input {
        repo: repo.into(),
        base: "HEAD".into(),
        patch,
        kind: Kind::Feature,
        justification: None,
        policy: None,
        work: work.into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: "Add safe_div(a, b), returning None when b is zero.".into(),
        scope_functions: vec!["safe_div".into()],
        now: None,
        origin: Default::default(),
        only: None,
        inferred_taint: vec![],
    }
}

#[test]
fn coverage_adequacy_behaviour_review_and_uncertainty_are_reported() {
    let repo = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let patch = feature_patch(repo.path());
    let reply = r#"[{"path":"mathx.py","line":13,"category":"compatibility","severity":"high","confidence":0.9,"evidence":"is_even now rejects zero and negatives; the task did not ask for that"}]"#;
    let mut reviewer = cerag_buildenv::synth::Recorded([reply.to_string()].into());
    let services = Services {
        registry: &cerag_verify::deps::Offline,
        reviewer: Some(&mut reviewer),
        reviewer_model: Some("recorded".into()),
        reviewer_score: None,
    };
    let r = cerag_verify::verify_full(&input(repo.path(), work.path(), patch), &mut HostRunner, services)
        .unwrap();
    let gate = |g: GateId| r.gates.iter().find(|x| x.gate == g).unwrap();
    let a = &r.advanced;

    // G10: the `return None` branch never ran; coverage below 100%, reported line by line.
    let (covered, exec) = a.coverage.expect("python trace coverage ran");
    assert!(covered < exec, "{covered}/{exec}");
    assert!(
        a.uncovered.iter().any(|u| u.starts_with("mathx.py:")),
        "{:?}",
        a.uncovered
    );
    // Mutants ran on the added lines; the surviving ones carry a suggested test.
    let ad = a.adequacy.as_ref().expect("mutants ran");
    assert!(ad.total > 0, "{ad:?}");
    assert!(
        ad.mutants
            .iter()
            .filter(|m| !m.killed && m.equivalence != Some(cerag_verify::judges::Equiv::Equivalent))
            .all(|m| m.suggestion.is_some())
    );
    // is_even() changed behaviour outside the plan's scope.
    assert!(
        a.differences.iter().any(|d| d.function == "is_even"),
        "{:?}",
        a.differences
    );
    assert!(
        gate(GateId::G10)
            .findings
            .iter()
            .any(|f| f.rule == "G10-behaviour" && f.message.contains("is_even"))
    );
    assert!(
        !gate(GateId::G10)
            .findings
            .iter()
            .any(|f| f.rule == "G10-behaviour" && f.message.contains("safe_div"))
    );

    // G11: the defaults pass a small change; nothing protected was touched.
    assert_eq!(gate(GateId::G11).status, Status::Passed);

    // G12: the unmeasured reviewer is advisory: a high-severity finding is a warning, never an error.
    let g12 = gate(GateId::G12);
    assert_eq!(a.review.len(), 1);
    assert!(
        g12.findings
            .iter()
            .any(|f| f.rule == "R-compatibility" && f.level == cerag_verify::tamper::Level::Warning)
    );
    assert!(g12.summary.contains("advisory"), "{}", g12.summary);
    assert!(a.human_review_required);
    assert_eq!(a.models, ["recorded"]);

    // G13 / C-43: every report carries a labelled uncertainty statement.
    assert_eq!(gate(GateId::G13).status, Status::Passed);
    assert_eq!(gate(GateId::G13).mode, Mode::Blocking);
    let areas: Vec<&str> = a.not_verified.iter().map(|s| s.area.as_str()).collect();
    for want in ["platforms", "runtime paths", "review"] {
        assert!(areas.contains(&want), "{want} in {areas:?}");
    }
    assert!(
        a.not_verified
            .iter()
            .any(|s| s.area == "runtime paths" && s.label == Label::NotVerified)
    );
    assert!(a.not_verified.iter().any(|s| s.label == Label::ReviewedOnly));
    // C-43's Unicode half: the security gate's Unicode engine ran.
    assert!(
        r.security_assessment.contains("cerag-unicode")
            || gate(GateId::G7).details.to_string().contains("cerag-unicode"),
        "{}",
        r.security_assessment
    );
}

#[test]
fn a_measured_reviewer_may_block_and_sensitive_changes_need_a_security_review() {
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    std::fs::create_dir_all(repo.path().join("app")).unwrap();
    std::fs::write(
        repo.path().join("app/auth.py"),
        "def check_password(given, stored):\n    return given == stored\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-qm", "auth"]);
    std::fs::write(
        repo.path().join("app/auth.py"),
        "def check_password(given, stored):\n    return given.startswith(stored)\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    let patch = git(repo.path(), &["diff", "--cached", "HEAD"]);
    git(repo.path(), &["reset", "-q", "--hard", "HEAD"]);
    let work = tempfile::tempdir().unwrap();
    let reply = r#"[{"path":"app/auth.py","line":2,"category":"security","severity":"high","confidence":0.95,"evidence":"any prefix of the stored password is accepted"}]"#;
    let mut reviewer = cerag_buildenv::synth::Recorded([reply.to_string()].into());
    let score = Score {
        judge: "recorded".into(),
        tp: 12,
        fp: 1,
        ..Score::default()
    }
    .finish();
    assert!(score.may_block);
    let mut i = input(repo.path(), work.path(), patch);
    i.kind = Kind::Fix;
    i.scope_functions = vec![];
    let r = cerag_verify::verify_full(
        &i,
        &mut HostRunner,
        Services {
            registry: &cerag_verify::deps::Offline,
            reviewer: Some(&mut reviewer),
            reviewer_model: Some("recorded".into()),
            reviewer_score: Some(score),
        },
    )
    .unwrap();
    let g12 = r.gates.iter().find(|x| x.gate == GateId::G12).unwrap();
    assert!(
        g12.findings
            .iter()
            .any(|f| f.rule == "R-security" && f.level == cerag_verify::tamper::Level::Error),
        "{:?}",
        g12.findings
    );
    assert_eq!(g12.status, Status::Failed);
    assert_eq!(g12.mode, Mode::Blocking);
    assert_eq!(r.verdict, cerag_verify::Verdict::Fail);
    assert!(r.advanced.human_security_review_required);
    assert!(r.advanced.sensitive.iter().any(|s| s.starts_with("app/auth.py")));
    assert_eq!(r.advanced.security_validation.len(), 5);
    let g11 = r.gates.iter().find(|x| x.gate == GateId::G11).unwrap();
    assert!(
        g11.findings
            .iter()
            .any(|f| f.rule == "G11-protected" && f.path == "app/auth.py")
    );
}

#[test]
fn inferred_taint_through_changed_files_is_a_finding_for_review() {
    use cerag_verify::advanced::TaintFlow;
    let repo = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let patch = feature_patch(repo.path());
    let flow = |path: &str| TaintFlow {
        source: "web.param".into(),
        sink: "store.run".into(),
        path: path.into(),
        line: 3,
        spec: "proposed by test/model".into(),
    };
    let mut i = input(repo.path(), work.path(), patch.clone());
    i.only = Some(vec![GateId::G0, GateId::G12]);
    i.inferred_taint = vec![flow("mathx.py"), flow("unchanged.py")];
    let services = Services {
        registry: &cerag_verify::deps::Offline,
        reviewer: None,
        reviewer_model: None,
        reviewer_score: None,
    };
    let r = cerag_verify::verify_full(&i, &mut HostRunner, services).unwrap();
    let g12 = r.gates.iter().find(|x| x.gate == GateId::G12).unwrap();
    let taint: Vec<_> = g12
        .findings
        .iter()
        .filter(|f| f.rule == "G12-inferred-taint")
        .collect();
    assert_eq!(taint.len(), 1, "only flows through changed files: {taint:?}");
    assert_eq!(taint[0].path, "mathx.py");
    assert_eq!(taint[0].level, cerag_verify::tamper::Level::Warning);
    assert!(taint[0].message.contains("not proof"));
    assert_eq!(r.advanced.inferred_taint, vec![flow("mathx.py")]);
    assert!(r.advanced.human_security_review_required);
    // Without flows nothing is claimed either way.
    let mut none = input(repo.path(), work.path(), patch);
    none.only = Some(vec![GateId::G0, GateId::G12]);
    let services = Services {
        registry: &cerag_verify::deps::Offline,
        reviewer: None,
        reviewer_model: None,
        reviewer_score: None,
    };
    let r = cerag_verify::verify_full(&none, &mut HostRunner, services).unwrap();
    let g12 = r.gates.iter().find(|x| x.gate == GateId::G12).unwrap();
    assert!(!g12.findings.iter().any(|f| f.rule == "G12-inferred-taint"));
    assert!(r.advanced.inferred_taint.is_empty());
}
