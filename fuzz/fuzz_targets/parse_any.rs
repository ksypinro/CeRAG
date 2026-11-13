#![no_main]
//! Fuzz target: every language's extractor on arbitrary bytes (BP-08). The first byte picks the
//! language. Extraction must not panic, every range must lie inside the input, and every symbol's
//! name range must spell its name.

use cerag_parse::{ExtractOptions, Registry, extract_text};
use libfuzzer_sys::fuzz_target;
use std::time::Duration;

fuzz_target!(|data: &[u8]| {
    let Some((&pick, rest)) = data.split_first() else { return };
    let langs = Registry::builtin().languages();
    let lang = &langs[pick as usize % langs.len()];
    let opts = ExtractOptions { timeout: Duration::from_millis(500), ..ExtractOptions::default() };
    let Ok(f) = extract_text(lang, rest, &opts) else { return };
    let n = rest.len() as u32;
    for s in &f.outline {
        assert!(s.body_range.end <= n && s.name_range.end <= n);
        if !s.name_range.is_empty() && f.precision == cerag_facts::Precision::Syntax {
            assert_eq!(&rest[s.name_range.start as usize..s.name_range.end as usize], s.name.as_bytes());
        }
    }
    for o in &f.occurrences {
        assert!(o.range.end <= n);
    }
});
