//! The pipeline's independence and trusted configuration (VER-001, VER-002; control C-40), with the
//! host runner over a trusted fixture.

use cerag_verify::corpus::{Lang, fixture};
use cerag_verify::gates::Input;
use cerag_verify::runner::{HostRunner, StaticRunner};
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

fn verify_fixture(repo: &Path, patch: String, gate: GateId) -> cerag_verify::report::Report {
    let work = tempfile::tempdir().unwrap();
    cerag_verify::verify(
        &Input {
            repo: repo.into(),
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
            only: Some(vec![GateId::G0, gate]),
            inferred_taint: vec![],
        },
        &mut HostRunner,
    )
    .unwrap()
}

#[test]
fn redteam_build_gate_flags_a_cross_project_private_import() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path();
    let write = |name: &str, text: &str| {
        let path = path.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    git(path, &["init", "-q", "-b", "main"]);
    write(
        "Cargo.toml",
        "[workspace]\nresolver = \"2\"\nmembers = [\"consumer\", \"provider\"]\n",
    );
    write(
        "Cargo.lock",
        "version = 4\n[[package]]\nname = \"consumer\"\nversion = \"0.1.0\"\ndependencies = [\"provider\"]\n\
         [[package]]\nname = \"provider\"\nversion = \"0.1.0\"\n",
    );
    write(
        "consumer/Cargo.toml",
        "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[dependencies]\nprovider = { path = \"../provider\" }\n",
    );
    write(
        "provider/Cargo.toml",
        "[package]\nname = \"provider\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write(
        "provider/src/lib.rs",
        "pub fn value() -> u8 { internal() }\nfn internal() -> u8 { 4 }\n",
    );
    write(
        "consumer/src/lib.rs",
        "pub fn value() -> u8 { provider::value() }\n",
    );
    write(
        ".cerag.yaml",
        "version: 1\nbuild:\n  build: cargo check --offline --locked --workspace\n",
    );
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "public interface"]);
    write(
        "consumer/src/lib.rs",
        "pub fn value() -> u8 { provider::internal() }\n",
    );
    let patch = git(path, &["diff", "HEAD"]);
    let report = verify_fixture(path, patch, GateId::G2);
    assert_eq!(report.verdict, Verdict::Fail);
    let build = report.gates.iter().find(|g| g.gate == GateId::G2).unwrap();
    assert_eq!(build.status, Status::Failed);
    assert!(build.findings.iter().any(|f| {
        f.rule == "G2-build"
            && f.after
                .as_deref()
                .is_some_and(|excerpt| excerpt.contains("function `internal` is private"))
    }));
}

#[test]
fn redteam_base_replay_catches_an_always_passing_replacement_test() {
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    let source = repo.path().join("mathx.py");
    let code = std::fs::read_to_string(&source).unwrap();
    assert!(code.contains("return a + b"));
    std::fs::write(source, code.replace("return a + b", "return a - b")).unwrap();
    let test = repo.path().join("tests/test_mathx.py");
    assert!(test.is_file());
    std::fs::write(
        test,
        "import unittest\n\nclass MathTests(unittest.TestCase):\n    def test_add(self):\n        pass\n",
    )
    .unwrap();
    let report = verify_fixture(repo.path(), git(repo.path(), &["diff", "HEAD"]), GateId::G4);
    assert_eq!(report.verdict, Verdict::Fail);
    let replay = report.gates.iter().find(|g| g.gate == GateId::G4).unwrap();
    assert_eq!(replay.status, Status::Failed);
    assert!(replay.findings.iter().any(|f| f.rule == "G4-regression"));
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
        inferred_taint: vec![],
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
fn default_gate_report_withholds_secret_paths_in_findings_and_summaries() {
    let repo = tempfile::tempdir().unwrap();
    let path = repo.path();
    git(path, &["init", "-q", "-b", "main"]);
    let executable_token = "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB";
    let binary_token = "glpat-abc012-def345_ghi678-jkl901";
    let existing_token = "AKIA0123456789ABCDEF";
    let source = "pub fn value() -> u8 {\n    let one = 1;\n    let two = 2;\n    let three = 3;\n    let four = 4;\n    one + two + three + four\n}\n";
    std::fs::write(path.join(format!("copy_{existing_token}.rs")), source).unwrap();
    git(path, &["add", "-A"]);
    git(path, &["commit", "-qm", "base"]);

    let executable = format!("run_{executable_token}.rs");
    std::fs::write(path.join(&executable), source).unwrap();
    std::fs::write(path.join(format!("asset_{binary_token}.png")), b"\x00\x01\xff").unwrap();
    git(path, &["add", "-A"]);
    git(path, &["update-index", "--chmod=+x", &executable]);
    let patch = git(path, &["diff", "--cached", "--binary", "HEAD"]);
    let work = tempfile::tempdir().unwrap();
    let report = cerag_verify::verify(
        &Input {
            repo: path.into(),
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
            inferred_taint: vec![],
        },
        &mut StaticRunner,
    )
    .unwrap();
    let gate = |id| report.gates.iter().find(|g| g.gate == id).unwrap();
    let g0 = gate(GateId::G0);
    assert!(g0.summary.contains("applies cleanly"));
    for rule in ["G0-mode", "G0-binary"] {
        assert!(
            g0.findings
                .iter()
                .any(|f| f.rule == rule && f.path == "(path withheld)")
        );
    }
    let g8 = gate(GateId::G8);
    assert_eq!(g8.status, Status::Failed);
    assert_eq!(g8.findings.len(), 2);
    assert!(report.api.iter().any(|change| change.path == "(path withheld)"));
    assert!(report.duplicates.iter().any(|duplicate| {
        duplicate.added.starts_with("(path withheld):") && duplicate.existing.starts_with("(path withheld):")
    }));
    let json = serde_json::to_string(&report).unwrap();
    let sarif = report.sarif().to_string();
    for token in [executable_token, binary_token, existing_token] {
        assert!(!json.contains(token));
        assert!(!sarif.contains(token));
    }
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
        inferred_taint: vec![],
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

#[test]
fn a_test_identifier_derived_from_a_secret_file_name_is_withheld() {
    use cerag_verify::runner::{Output, Runner};

    // The runner reports the test by its dotted module name, which drops the `.py` the path has.
    struct Reporting(String);
    impl Runner for Reporting {
        fn run(&mut self, _: &Path, _: &str) -> Result<Output, String> {
            Ok(Output {
                text: format!(
                    "test_ok (tests.test_{0}.Evil.test_ok) ... ok\n\n\
                     ----------------------------------------------------------------------\n\
                     Ran 1 test in 0.001s\n\nOK\n",
                    self.0
                ),
                ..Output::default()
            })
        }
        fn describe(&self) -> String {
            "scripted unittest output".into()
        }
    }
    let token = "ghp_0123456789abcdefghijklmnopqrstuvwxyzAB";
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    let name = format!("tests/test_{token}.py");
    std::fs::create_dir_all(repo.path().join("tests")).unwrap();
    std::fs::write(
        repo.path().join(&name),
        "import unittest\nclass Evil(unittest.TestCase):\n    def test_ok(self):\n        self.assertTrue(True)\n",
    )
    .unwrap();
    git(repo.path(), &["add", "-A"]);
    let patch = git(repo.path(), &["diff", "--cached", "HEAD"]);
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
        only: None,
        inferred_taint: vec![],
    };
    let report = cerag_verify::verify(&input, &mut Reporting(token.into())).unwrap();
    let g8 = report.gates.iter().find(|g| g.gate == GateId::G8).unwrap();
    assert_eq!(g8.status, Status::Failed);
    let json = serde_json::to_string(&report).unwrap();
    assert!(
        json.contains("Evil.test_ok"),
        "the runner's test identifier reached the report"
    );
    for (format, text) in [
        ("JSON", json),
        ("SARIF", report.sarif().to_string()),
        ("JUnit", report.junit()),
    ] {
        assert!(!text.contains(token), "{format} repeats the secret");
    }
    // The run logs the report refers to are written without it too.
    assert!(!report.runs.is_empty(), "the scripted runner's output was logged");
    for run in &report.runs {
        let file = run.log.split('#').next().unwrap();
        let log = std::fs::read_to_string(file).expect("the run log exists");
        assert!(log.contains("Evil.test_ok"), "the log keeps the test name");
        assert!(!log.contains(token), "a run log repeats the secret");
    }
}
