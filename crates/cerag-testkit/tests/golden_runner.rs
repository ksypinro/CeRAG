//! Exercises the golden runner on a small fixture suite.

use cerag_testkit::run_golden;
use std::path::Path;

fn uppercase_reversed_if_multiline(case: &Path) -> String {
    let text = std::fs::read_to_string(case.join("input/text.txt")).unwrap();
    let upper = text.to_uppercase();
    if upper.lines().count() > 1 {
        let mut lines: Vec<&str> = upper.lines().collect();
        lines.reverse();
        lines.join("\n") + "\n"
    } else {
        upper
    }
}

#[test]
fn fixture_suite_passes() {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let n = run_golden(&suite, uppercase_reversed_if_multiline).unwrap();
    assert_eq!(n, 2);
}

#[test]
fn wrong_output_fails_with_case_name() {
    if std::env::var("UPDATE_GOLDEN").is_ok() {
        return;
    }
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let err = run_golden(&suite, |_| "nope\n".to_string()).unwrap_err();
    let names: Vec<&str> = err.cases.iter().map(|(c, _)| c.as_str()).collect();
    assert_eq!(names, ["lines", "upper"]);
}

#[test]
fn empty_or_missing_suite_fails() {
    let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/no-such-suite");
    assert!(run_golden(&missing, |_| String::new()).is_err());
}
