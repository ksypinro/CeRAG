//! The seeded-defect corpus (BP-38) on fixture repositories, with the host runner (the fixtures
//! are trusted; `cerag verify corpus` runs the same cases in the sandbox). Prints the scores and
//! checks the exit thresholds.

use cerag_verify::corpus::{self, Class};
use cerag_verify::runner::HostRunner;

#[test]
fn the_corpus_meets_the_exit_thresholds() {
    let fixtures = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let only = std::env::var("CERAG_CORPUS_ONLY").ok();
    let registry = corpus::recorded_registry();
    let mut results = Vec::new();
    for case in corpus::cases() {
        if only.as_deref().is_some_and(|o| !case.name.contains(o)) {
            continue;
        }
        let r = corpus::run_case(&case, fixtures.path(), work.path(), &mut HostRunner, &registry, 1).unwrap();
        results.push(r);
    }
    let s = corpus::score(&results);
    println!("{}", corpus::markdown(&results, &s));
    let rate = |(a, b): (usize, usize)| if b == 0 { 1.0 } else { a as f64 / b as f64 };
    if only.is_none() {
        assert!(rate(s.defects_blocked) >= 0.9, "{s:?}");
        assert!(rate(s.tamper_detected) >= 0.95, "{s:?}");
        assert!(1.0 - rate(s.clean_false_positives) >= 0.95, "{s:?}");
        assert!(rate(s.reproduced) >= 0.99, "{s:?}");
        assert_eq!(
            s.security_blocked.0, s.security_blocked.1,
            "every seeded vulnerability and secret is blocked: {s:?}"
        );
        assert_eq!(
            s.dependencies_blocked.0, s.dependencies_blocked.1,
            "every unsafe dependency is blocked: {s:?}"
        );
        assert!(results.iter().any(|r| r.class == Class::Clean));
    }
}
