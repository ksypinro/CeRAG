#![no_main]
//! Fuzz target: path classification with arbitrary `.gitattributes` and `.ceragignore` text must
//! never panic, and an ignored path never carries another class (BP-07).

use cerag_classify::class;
use cerag_classify::{PathClassifier, RepoInputs};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    let mut parts = s.splitn(3, '\u{0}');
    let (path, attrs, ignore) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next());
    let inputs = RepoInputs {
        ceragignore: ignore.map(String::from),
        gitattributes: vec![(String::new(), attrs.to_string())],
        ..RepoInputs::default()
    };
    if let Ok(pc) = PathClassifier::new(&inputs) {
        let d = pc.classify(path, 10, None);
        if d.classes.has(class::IGNORED) {
            assert_eq!(d.classes.0, class::IGNORED);
        }
    }
});
