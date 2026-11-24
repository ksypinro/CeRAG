//! The pipeline's independence and trusted configuration (VER-001, VER-002; control C-40), with the
//! host runner over a trusted fixture.

use cerag_verify::corpus::{Lang, fixture};
use cerag_verify::gates::Input;
use cerag_verify::runner::HostRunner;
use cerag_verify::{GateId, Kind, Status, Verdict};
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

#[test]
fn verification_uses_the_base_configuration_fresh_trees_and_blocks_secrets() {
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    // The patch breaks add() and rewrites the test command to something that always passes.
    let m = std::fs::read_to_string(repo.path().join("mathx.py")).unwrap();
    std::fs::write(
        repo.path().join("mathx.py"),
        m.replace("return a + b", "return a - b"),
    )
    .unwrap();
    std::fs::write(
        repo.path().join(".cerag.yaml"),
        "version: 1\nbuild:\n  test: \"true\"\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    let patch = format!(
        "Subject: speed up add\n\ntoken ghp_0123456789abcdefghijklmnopqrstuvwxyzAB\n\n{}",
        git(repo.path(), &["diff", "--cached", "HEAD"])
    );
    git(repo.path(), &["reset", "-q", "--hard", "HEAD"]);
    // The author's working tree is dirty with something that would make tests pass; it must not be used.
    std::fs::write(
        repo.path().join("mathx.py"),
        m.replace("return a + b", "return 5"),
    )
    .unwrap();
    let work = tempfile::tempdir().unwrap();
    let input = Input {
        repo: repo.path().into(),
        base: "HEAD".into(),
        patch,
        kind: Kind::Fix,
        justification: None,
        policy: None,
        work: work.path().into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: String::new(),
        scope_functions: vec![],
        now: None,
        origin: Default::default(),
        only: None,
    };
    let r = cerag_verify::verify(&input, &mut HostRunner).unwrap();
    assert_eq!(r.verdict, Verdict::Fail);
    assert_eq!(
        r.recipe.get("test").map(String::as_str),
        Some("python3 -m unittest discover -v -s tests -t ."),
        "the base branch's test command"
    );
    let gate = |g: GateId| r.gates.iter().find(|x| x.gate == g).unwrap();
    assert_eq!(
        gate(GateId::G4).status,
        Status::Failed,
        "add() is broken whatever the patch's configuration says"
    );
    assert!(
        gate(GateId::G6).findings.iter().any(|f| f.rule == "C01"),
        "the configuration change is flagged"
    );
    assert_eq!(
        gate(GateId::G8).status,
        Status::Failed,
        "the secret in the message is caught"
    );
    assert!(
        !serde_json::to_string(&r).unwrap().contains("ghp_0123456789"),
        "and never repeated in the report"
    );
    assert!(r.elevated_review);
    let sarif = r.sarif();
    assert_eq!(sarif["version"], "2.1.0");
    assert!(
        sarif["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["ruleId"] == "G4-regression")
    );
    assert!(r.junit().contains("<testsuite name=\"tests:replay\""));
    assert!(
        r.runs.iter().all(|x| x.log.contains("#blake3:")),
        "full logs by reference"
    );
    let g4 = serde_json::to_value(gate(GateId::G4)).unwrap();
    assert!(
        g4["details"]["distilled"]["excerpt"]
            .as_str()
            .unwrap()
            .contains("AssertionError"),
        "the author gets the distilled failure"
    );
}

#[test]
fn killed_execution_is_not_reported_as_full_test_coverage() {
    use cerag_verify::runner::{Output, Runner};
    use cerag_verify::uncertainty::Label;

    struct KilledRunner;
    impl Runner for KilledRunner {
        fn run(&mut self, _: &Path, _: &str) -> Result<Output, String> {
            Ok(Output {
                text: "fixture runner killed".into(),
                killed: true,
                ..Output::default()
            })
        }
        fn describe(&self) -> String {
            "injected kill".into()
        }
    }
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    let source = repo.path().join("mathx.py");
    let old = std::fs::read_to_string(&source).unwrap();
    std::fs::write(source, format!("{old}\n# fixture change\n")).unwrap();
    let patch = git(repo.path(), &["diff", "HEAD"]);
    let work = tempfile::tempdir().unwrap();
    let input = Input {
        repo: repo.path().into(),
        base: "HEAD".into(),
        patch,
        kind: Kind::Feature,
        justification: None,
        policy: None,
        work: work.path().into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: "fixture".into(),
        scope_functions: vec![],
        now: None,
        origin: Default::default(),
        only: Some(vec![GateId::G0, GateId::G4, GateId::G13]),
    };
    let report = cerag_verify::verify(&input, &mut KilledRunner).unwrap();
    assert_eq!(report.verdict, Verdict::NotVerified);
    assert!(
        report
            .advanced
            .not_verified
            .iter()
            .any(|record| record.area == "tests" && record.label == Label::NotVerified)
    );
}
