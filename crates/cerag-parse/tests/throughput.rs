//! Throughput (BP-08 exit criterion: at least 20 MB of source per second per core).
//!
//! Ignored by default; run in release mode:
//! `cargo test --release -p cerag-parse --test throughput -- --ignored --nocapture`.
//! Each golden fixture (a valid file of 0.5 to 2 KB) is extracted on one thread, as a separate job,
//! until 4 MB have been processed: parse only, full extraction, and outline only (no occurrences).
//! Per-file overhead is included, as in ingest.

use cerag_parse::{ExtractOptions, Overrides, Registry, extract_text};
use std::time::{Duration, Instant};

#[test]
#[ignore]
fn throughput_per_language() {
    let suite = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let reg = Registry::builtin();
    let mut rows = Vec::new();
    let mut cases: Vec<_> = std::fs::read_dir(&suite)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .collect();
    cases.sort();
    for case in cases {
        let f = std::fs::read_dir(case.join("input"))
            .unwrap()
            .filter_map(Result::ok)
            .next()
            .unwrap();
        let name = f.file_name().to_string_lossy().into_owned();
        let bytes = std::fs::read(f.path()).unwrap();
        let Some(lang) = reg.detect(&name, Some(&bytes), &Overrides::default()) else {
            continue;
        };
        let opts = ExtractOptions {
            timeout: Duration::from_secs(60),
            ..ExtractOptions::default()
        };
        // Per file, as ingest runs: the fixture extracted repeatedly until 4 MB have been processed.
        let reps = (4usize << 20).div_ceil(bytes.len());
        let mb = (reps * bytes.len()) as f64 / 1e6;
        let facts = extract_text(lang, &bytes, &opts).unwrap(); // warm up
        let t = Instant::now();
        if let Some(g) = &lang.grammar {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&(cerag_parse::grammars::grammar(g).unwrap().language)())
                .unwrap();
            for _ in 0..reps {
                p.parse(&bytes, None).unwrap();
            }
        }
        let parse = t.elapsed().as_secs_f64();
        let t = Instant::now();
        for _ in 0..reps {
            extract_text(lang, &bytes, &opts).unwrap();
        }
        let full = t.elapsed().as_secs_f64();
        let no_occ = ExtractOptions {
            occurrences: false,
            ..opts
        };
        let t = Instant::now();
        for _ in 0..reps {
            extract_text(lang, &bytes, &no_occ).unwrap();
        }
        let outline_only = t.elapsed().as_secs_f64();
        rows.push(format!(
            "| {} | {} | {:.1} | {} | {:.1} | {:.1} | {} |",
            lang.name,
            if lang.grammar.is_some() {
                "syntax"
            } else {
                "pattern"
            },
            mb,
            if lang.grammar.is_some() {
                format!("{:.1}", mb / parse)
            } else {
                "-".into()
            },
            mb / full,
            mb / outline_only,
            facts.outline.len()
        ));
    }
    println!("| Language | Precision | MB | Parse MB/s | Full MB/s | Outline-only MB/s | Symbols |");
    println!("|---|---|---|---|---|---|---|");
    for r in rows {
        println!("{r}");
    }
}
