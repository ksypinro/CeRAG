//! G14 (VER-102, BP-56) end to end with the host runner: a Hypothesis property over the Python
//! fixture. A patch that breaks the property for some inputs fails G14 (the property passes on the
//! base); a patch that keeps it passes; a change no harness covers skips G14. Skipped, with a message,
//! where `python3` cannot import `hypothesis`.

use cerag_verify::corpus::{Lang, fixture};
use cerag_verify::gates::Input;
use cerag_verify::runner::HostRunner;
use cerag_verify::{GateId, Kind, Status};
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

const PROPERTY: &str = "from hypothesis import given, strategies as st\nimport unittest\n\nfrom mathx import clamp\n\n\nclass TestClampProperty(unittest.TestCase):\n    @given(st.integers(), st.integers(min_value=-50, max_value=0), st.integers(min_value=0, max_value=50))\n    def test_clamp_stays_in_range(self, x, lo, hi):\n        self.assertTrue(lo <= clamp(x, lo, hi) <= hi)\n";

fn patch(repo: &Path, from: &str, to: &str) -> String {
    let m = std::fs::read_to_string(repo.join("mathx.py")).unwrap();
    assert!(m.contains(from));
    std::fs::write(repo.join("mathx.py"), m.replace(from, to)).unwrap();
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
        kind: Kind::Refactor,
        justification: None,
        policy: None,
        work: work.into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: "Simplify clamp.".into(),
        scope_functions: vec!["clamp".into()],
        now: None,
        origin: Default::default(),
        only: Some(vec![GateId::G0, GateId::G14]),
        inferred_taint: vec![],
    }
}

#[test]
fn a_property_the_patch_breaks_fails_g14() {
    let has = std::process::Command::new("python3")
        .args(["-c", "import hypothesis"])
        .status()
        .is_ok_and(|s| s.success());
    if !has {
        eprintln!("skipped: python3 cannot import hypothesis");
        return;
    }
    let repo = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    std::fs::write(repo.path().join("tests/test_clamp_property.py"), PROPERTY).unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "a property"]);

    let gate = |p: String| {
        let work = tempfile::tempdir().unwrap();
        let r = cerag_verify::verify(&input(repo.path(), work.path(), p), &mut HostRunner).unwrap();
        r.gates.into_iter().find(|g| g.gate == GateId::G14).unwrap()
    };
    // Below the range, one too low: every x < lo breaks the property. (An off-by-one at a single input,
    // such as `x > hi + 1`, is often missed in Hypothesis's default 100 examples.)
    let broken = gate(patch(
        repo.path(),
        "    if x < lo:\n        return lo\n",
        "    if x < lo:\n        return lo - 1\n",
    ));
    eprintln!(
        "{}: {}",
        broken.summary,
        serde_json::to_string(&broken.findings).unwrap()
    );
    assert_eq!(broken.status, Status::Failed, "{}", broken.summary);
    assert!(
        broken
            .findings
            .iter()
            .any(|f| f.rule == "G14-failed" && f.message.contains("hypothesis"))
    );
    let checks = &broken.details["checks"];
    assert_eq!(checks[0]["patched"], "failed");
    assert_eq!(checks[0]["base"], "passed");
    // The same behaviour written differently keeps the property.
    let kept = gate(patch(
        repo.path(),
        "    if x < lo:\n        return lo\n    if x > hi:\n        return hi\n    return x\n",
        "    return max(lo, min(x, hi))\n",
    ));
    assert_eq!(kept.status, Status::Passed, "{}", kept.summary);
    // A change no harness covers.
    std::fs::write(repo.path().join("notes.py"), "X = 1\n").unwrap();
    git(repo.path(), &["add", "-A"]);
    let p = git(repo.path(), &["diff", "--cached", "HEAD"]);
    git(repo.path(), &["reset", "-q", "--hard", "HEAD"]);
    git(repo.path(), &["clean", "-qfd"]);
    assert_eq!(gate(p).status, Status::Skipped);
}
