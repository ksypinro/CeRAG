//! Parallel candidates (CHG-097, BP-56) with the host runner over the Python fixture: four candidate
//! patches for one task. One does not compile; one passes its own tests but returns 0 where the task
//! asks for None; two are correct and behave alike. Verification and the differential vote pick a
//! correct one, and the wrong one is shown disagreeing with both.

use cerag_verify::corpus::{Lang, fixture};
use cerag_verify::gates::Input;
use cerag_verify::runner::HostRunner;
use cerag_verify::select::{Candidate, select};
use cerag_verify::{Kind, Verdict};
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

const TEST: &str = "import unittest\n\nfrom mathx import safe_div\n\n\nclass TestDiv(unittest.TestCase):\n    def test_div(self):\n        self.assertEqual(safe_div(4, 2), 2)\n";

/// A candidate that appends `body` to `mathx.py` and adds the test.
fn candidate(repo: &Path, body: &str) -> String {
    let m = std::fs::read_to_string(repo.join("mathx.py")).unwrap();
    std::fs::write(repo.join("mathx.py"), format!("{m}\n\n{body}")).unwrap();
    std::fs::write(repo.join("tests/test_div.py"), TEST).unwrap();
    git(repo, &["add", "-A"]);
    let p = git(repo, &["diff", "--cached", "HEAD"]);
    git(repo, &["reset", "-q", "--hard", "HEAD"]);
    git(repo, &["clean", "-qfd"]);
    p
}

#[test]
fn verification_and_the_differential_vote_choose_among_candidates() {
    let repo = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    fixture(Lang::Python, repo.path());
    let broken = candidate(repo.path(), "def safe_div(a, b)\n    return a / b\n");
    let wrong = candidate(
        repo.path(),
        "def safe_div(a, b):\n    if b == 0:\n        return 0\n    return a / b\n",
    );
    let right = candidate(
        repo.path(),
        "def safe_div(a, b):\n    if b == 0:\n        return None\n    return a / b\n",
    );
    let also_right = candidate(
        repo.path(),
        "def safe_div(a, b):\n    return None if b == 0 else a / b\n",
    );
    let candidates = vec![
        Candidate {
            id: "c1".into(),
            patch: broken,
        },
        Candidate {
            id: "c2".into(),
            patch: wrong,
        },
        Candidate {
            id: "c3".into(),
            patch: right,
        },
        Candidate {
            id: "c4".into(),
            patch: also_right,
        },
    ];
    let input = Input {
        repo: repo.path().into(),
        base: "HEAD".into(),
        patch: String::new(),
        kind: Kind::Feature,
        justification: None,
        policy: None,
        work: work.path().into(),
        deps: None,
        dispositions: None,
        plan: None,
        task: "Add safe_div(a, b), returning None when b is zero.".into(),
        scope_functions: vec!["safe_div".into()],
        now: None,
        origin: Default::default(),
        only: None,
        inferred_taint: vec![],
    };
    let sel = select(&input, &candidates, &mut HostRunner, &cerag_verify::deps::Offline);
    let order: Vec<(&str, Verdict, usize)> = sel
        .ranked
        .iter()
        .map(|s| (s.id.as_str(), s.verdict, s.agreement))
        .collect();
    eprintln!("{}", serde_json::to_string_pretty(&sel).unwrap());
    // The broken candidate fails verification and is last.
    assert_eq!(order.last().unwrap().0, "c1", "{order:?}");
    assert_eq!(order.last().unwrap().1, Verdict::Fail);
    // The two correct candidates agree with each other; the wrong one agrees with neither.
    let get = |id: &str| sel.ranked.iter().find(|s| s.id == id).unwrap();
    assert_eq!(get("c3").agreement, 1);
    assert_eq!(get("c4").agreement, 1);
    assert_eq!(get("c2").agreement, 0);
    assert_eq!(get("c2").disagrees_with.len(), 2, "{:?}", get("c2"));
    assert!(get("c2").disagrees_with[0].contains("safe_div("));
    // A correct one wins; the wrong one passed its own tests but ranks below both.
    let winner = sel.winner.as_deref().unwrap();
    assert!(winner == "c3" || winner == "c4", "{order:?}");
    let pos = |id: &str| sel.ranked.iter().position(|s| s.id == id).unwrap();
    assert!(pos("c2") > pos("c3") && pos("c2") > pos("c4"), "{order:?}");
    // Between the two correct ones, execution evidence decides (here: the uncovered branch of one
    // is a coverage warning), never a model.
    assert!(
        ["behaves as", "warnings", "smaller", "equal"]
            .iter()
            .any(|w| sel.reason.contains(w)),
        "{}",
        sel.reason
    );
}
