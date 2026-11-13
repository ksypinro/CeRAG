#![no_main]
//! Fuzz target: the regex-to-trigram planner is sound (BP-09). Input is a pattern and a document
//! separated by a NUL byte; whenever the pattern matches the document, the planned query must accept
//! the document's trigrams.

use cerag_lexical::trigram::{plan_pattern, trigrams};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else { return };
    let Some((pattern, doc)) = s.split_once('\0') else { return };
    for ci in [false, true] {
        let Ok(re) = regex::RegexBuilder::new(pattern).case_insensitive(ci).size_limit(1 << 20).build() else { return };
        let Ok(q) = plan_pattern(pattern, ci) else { return };
        if re.is_match(doc) {
            assert!(q.matches(&trigrams(doc.as_bytes())), "planner lost a match");
        }
    }
});
