//! Latency on a class-M-sized index (BP-09 exit criterion; NFR-001: literal p95 at most 300 ms, symbol
//! p95 at most 100 ms, warm index, measured at the server).
//!
//! Ignored by default. Run in release mode:
//! `cargo test --release -p cerag-lexical --test latency -- --ignored --nocapture`.
//! Corpus: `CERAG_BENCH_CORPUS` (default: the local cargo registry sources), up to 16,000 unique text
//! files, parsed once, then replicated under `copyN/` prefixes to `CERAG_BENCH_FILES` files (default
//! 100,000, the class M ceiling). Identical copies reuse one lexical document, as content addressing does.

use cerag_lexical::{
    DocMeta, Filters, Limits, Mode, Shard, ShardBuilder, TextSource, grep, lex_doc, symbols,
};
use cerag_parse::{ExtractOptions, Overrides, Registry, extract_text};
use cerag_testkit::secrets::Lcg;
use std::collections::HashMap;
use std::time::{Duration, Instant};

struct Texts(HashMap<String, String>);

impl TextSource for Texts {
    fn text(&self, d: &DocMeta) -> Option<String> {
        self.0.get(&d.blob).cloned()
    }
}

fn pct(v: &mut [Duration], p: f64) -> f64 {
    v.sort();
    v[((v.len() as f64 * p) as usize).min(v.len() - 1)].as_secs_f64() * 1000.0
}

#[test]
#[ignore]
fn class_m_latency() {
    let root = std::env::var("CERAG_BENCH_CORPUS").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap();
        std::fs::read_dir(format!("{home}/.cargo/registry/src"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .display()
            .to_string()
    });
    let target: usize = std::env::var("CERAG_BENCH_FILES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100_000);
    let reg = Registry::builtin();
    let t = Instant::now();
    let mut unique = Vec::new();
    let mut bytes_total = 0usize;
    for e in ignore::WalkBuilder::new(&root).hidden(false).build().flatten() {
        if unique.len() >= 16_000 {
            break;
        }
        if !e.file_type().is_some_and(|t| t.is_file()) || e.metadata().map(|m| m.len()).unwrap_or(0) > 1 << 20
        {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        let path = e.path().strip_prefix(&root).unwrap().display().to_string();
        let lang = reg.detect(&path, Some(text.as_bytes()), &Overrides::default());
        let facts = lang.and_then(|l| extract_text(l, text.as_bytes(), &ExtractOptions::default()).ok());
        let doc = lex_doc(&text, facts.as_ref());
        bytes_total += text.len();
        unique.push((path, text, lang.map(|l| (l.name.clone(), l.tier)), doc));
    }
    let parse_s = t.elapsed().as_secs_f64();
    let t = Instant::now();
    let mut shards: Vec<Shard> = Vec::new();
    let mut b = ShardBuilder::default();
    let mut n = 0;
    'outer: for copy in 0.. {
        for (i, (path, text, lang, doc)) in unique.iter().enumerate() {
            if n >= target {
                break 'outer;
            }
            b.add(
                DocMeta {
                    path: format!("copy{copy}/{path}"),
                    blob: format!("b{i}"),
                    classes: 0,
                    language: lang.as_ref().map(|l| l.0.clone()),
                    tier: lang.as_ref().map(|l| l.1).unwrap_or(3),
                    lines: text.lines().count() as u32,
                },
                doc.clone(),
            );
            n += 1;
            if b.len() == cerag_lexical::index::SHARD_DOCS {
                shards.push(std::mem::take(&mut b).build());
            }
        }
    }
    if !b.is_empty() {
        shards.push(b.build());
    }
    let build_s = t.elapsed().as_secs_f64();
    let (mut tri, mut terms, mut fsts) = (0, 0, 0);
    for s in &shards {
        let (a, b, c) = s.sizes();
        tri += a;
        terms += b;
        fsts += c;
    }
    let texts = Texts(
        unique
            .iter()
            .enumerate()
            .map(|(i, u)| (format!("b{i}"), u.1.clone()))
            .collect(),
    );

    // Queries drawn from the corpus: identifiers for literal and symbol search.
    let mut g = Lcg(7);
    let all_syms: Vec<String> = shards[0]
        .symbols
        .iter()
        .map(|(_, s)| s.name.clone())
        .filter(|s| s.len() >= 4)
        .collect();
    let words: Vec<String> = unique
        .iter()
        .flat_map(|u| {
            cerag_lexical::tokenize::identifiers(&u.1)
                .map(|(_, s)| s.to_string())
                .take(50)
                .collect::<Vec<_>>()
        })
        .filter(|w| w.len() >= 5)
        .collect();
    let limits = Limits {
        max_results: 50,
        ..Limits::default()
    };
    let f = Filters::default();
    let mut lit = Vec::new();
    for _ in 0..300 {
        let q = &words[(g.next_u31() as usize) % words.len()];
        let t = Instant::now();
        grep(
            &shards,
            &texts,
            q,
            &Mode::Literal {
                case_insensitive: false,
                whole_word: false,
            },
            &f,
            &limits,
        )
        .unwrap();
        lit.push(t.elapsed());
    }
    let mut lit_ci = Vec::new();
    for _ in 0..100 {
        let q = &words[(g.next_u31() as usize) % words.len()];
        let t = Instant::now();
        grep(
            &shards,
            &texts,
            &q.to_uppercase(),
            &Mode::Literal {
                case_insensitive: true,
                whole_word: false,
            },
            &f,
            &limits,
        )
        .unwrap();
        lit_ci.push(t.elapsed());
    }
    let mut rx = Vec::new();
    for _ in 0..100 {
        let q = &words[(g.next_u31() as usize) % words.len()];
        let pat = format!(r"fn {}\w*\(", regex::escape(&q[..3]));
        let t = Instant::now();
        grep(
            &shards,
            &texts,
            &pat,
            &Mode::Regex {
                case_insensitive: false,
            },
            &f,
            &limits,
        )
        .unwrap();
        rx.push(t.elapsed());
    }
    let mut sym = Vec::new();
    for i in 0..300 {
        let s = &all_syms[(g.next_u31() as usize) % all_syms.len()];
        let q = match i % 3 {
            0 => s.clone(),
            1 => s[..s.len().min(4)].to_string(),
            _ => format!("{}x", &s[..s.len() - 1]),
        };
        let t = Instant::now();
        symbols(&shards, &q, &f, &limits);
        sym.push(t.elapsed());
    }
    let mut ranked = Vec::new();
    for _ in 0..100 {
        let q = format!(
            "{} {}",
            words[(g.next_u31() as usize) % words.len()],
            words[(g.next_u31() as usize) % words.len()]
        );
        let t = Instant::now();
        cerag_lexical::ranked(&shards, &q, &f, &limits);
        ranked.push(t.elapsed());
    }
    println!(
        "corpus: {} unique files, {:.1} MB, replicated to {n} files in {} shards",
        unique.len(),
        bytes_total as f64 / 1e6,
        shards.len()
    );
    println!("parse+lexdoc {parse_s:.1} s; shard build {build_s:.1} s");
    println!(
        "index sizes: trigram {:.1} MB, terms {:.1} MB, symbol fst {:.1} MB",
        tri as f64 / 1e6,
        terms as f64 / 1e6,
        fsts as f64 / 1e6
    );
    println!("| Query | n | p50 ms | p95 ms | Objective p95 |");
    println!("|---|---|---|---|---|");
    println!(
        "| literal | {} | {:.1} | {:.1} | 300 |",
        lit.len(),
        pct(&mut lit, 0.5),
        pct(&mut lit, 0.95)
    );
    println!(
        "| literal, case-insensitive | {} | {:.1} | {:.1} | 300 |",
        lit_ci.len(),
        pct(&mut lit_ci, 0.5),
        pct(&mut lit_ci, 0.95)
    );
    println!(
        "| regex | {} | {:.1} | {:.1} | 300 |",
        rx.len(),
        pct(&mut rx, 0.5),
        pct(&mut rx, 0.95)
    );
    println!(
        "| symbol (exact, prefix, fuzzy) | {} | {:.1} | {:.1} | 100 |",
        sym.len(),
        pct(&mut sym, 0.5),
        pct(&mut sym, 0.95)
    );
    println!(
        "| ranked (BM25F) | {} | {:.1} | {:.1} | 500 (hybrid) |",
        ranked.len(),
        pct(&mut ranked, 0.5),
        pct(&mut ranked, 0.95)
    );
}
