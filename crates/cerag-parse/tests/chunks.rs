//! Chunk quality per Tier 1 language (BP-28: RET-030). A generated file per language, large enough to
//! need splitting, with one function too large for a chunk and many small definitions:
//! - chunks tile the file and stay within the size window (at most the maximum; below the minimum only
//!   where merging would pass the maximum);
//! - no boundary falls inside a statement or declaration that fits in a chunk;
//! - the chunk set matches its golden summary (`UPDATE_GOLDEN=1` rewrites them).

use cerag_chunk::{Sizes, tokens};
use cerag_facts::ChunkKind;
use cerag_parse::{Job, Registry, worker::run_job};

use std::path::PathBuf;

/// (language, file name, small definition `{i}`, statement `{i}`, oversized function header and footer).
struct Lang {
    name: &'static str,
    file: &'static str,
    small: &'static str,
    stmt: &'static str,
    big_open: &'static str,
    big_close: &'static str,
}

const LANGS: [Lang; 10] = [
    Lang {
        name: "python",
        file: "m.py",
        small: "def helper_{i}(order, rate):\n    total = order.amount * rate + {i}\n    if total > 100:\n        total = total - 10\n    return total\n\n\n",
        stmt: "    value_{i} = compute_total(items, {i}) + adjust(value_{i}, rate)\n",
        big_open: "def process_everything(items, rate):\n",
        big_close: "    return items\n",
    },
    Lang {
        name: "javascript",
        file: "m.js",
        small: "function helper{i}(order, rate) {\n  let total = order.amount * rate + {i};\n  if (total > 100) {\n    total -= 10;\n  }\n  return total;\n}\n\n",
        stmt: "  const value{i} = computeTotal(items, {i}) + adjust(value, rate);\n",
        big_open: "function processEverything(items, rate) {\n  let value = 0;\n",
        big_close: "  return items;\n}\n",
    },
    Lang {
        name: "typescript",
        file: "m.ts",
        small: "export function helper{i}(order: Order, rate: number): number {\n  let total = order.amount * rate + {i};\n  if (total > 100) {\n    total -= 10;\n  }\n  return total;\n}\n\n",
        stmt: "  const value{i}: number = computeTotal(items, {i}) + adjust(value, rate);\n",
        big_open: "export function processEverything(items: Item[], rate: number): Item[] {\n  let value = 0;\n",
        big_close: "  return items;\n}\n",
    },
    Lang {
        name: "java",
        file: "M.java",
        small: "    static int helper{i}(Order order, int rate) {\n        int total = order.amount * rate + {i};\n        if (total > 100) {\n            total -= 10;\n        }\n        return total;\n    }\n\n",
        stmt: "        int value{i} = computeTotal(items, {i}) + adjust(value, rate);\n",
        big_open: "class M {\n    static List<Item> processEverything(List<Item> items, int rate) {\n        int value = 0;\n",
        big_close: "        return items;\n    }\n",
    },
    Lang {
        name: "kotlin",
        file: "m.kt",
        small: "fun helper{i}(order: Order, rate: Int): Int {\n    var total = order.amount * rate + {i}\n    if (total > 100) {\n        total -= 10\n    }\n    return total\n}\n\n",
        stmt: "    val value{i} = computeTotal(items, {i}) + adjust(value, rate)\n",
        big_open: "fun processEverything(items: List<Item>, rate: Int): List<Item> {\n    val value = 0\n",
        big_close: "    return items\n}\n",
    },
    Lang {
        name: "go",
        file: "m.go",
        small: "func helper{i}(order Order, rate int) int {\n\ttotal := order.Amount*rate + {i}\n\tif total > 100 {\n\t\ttotal -= 10\n\t}\n\treturn total\n}\n\n",
        stmt: "\tvalue{i} := computeTotal(items, {i}) + adjust(value, rate)\n\t_ = value{i}\n",
        big_open: "package m\n\nfunc processEverything(items []Item, rate int) []Item {\n\tvalue := 0\n",
        big_close: "\treturn items\n}\n\n",
    },
    Lang {
        name: "rust",
        file: "m.rs",
        small: "pub fn helper_{i}(order: &Order, rate: u64) -> u64 {\n    let mut total = order.amount * rate + {i};\n    if total > 100 {\n        total -= 10;\n    }\n    total\n}\n\n",
        stmt: "    let value_{i} = compute_total(&items, {i}) + adjust(value, rate);\n",
        big_open: "pub fn process_everything(items: Vec<Item>, rate: u64) -> Vec<Item> {\n    let value = 0;\n",
        big_close: "    items\n}\n\n",
    },
    Lang {
        name: "c",
        file: "m.c",
        small: "int helper_{i}(struct order *o, int rate) {\n    int total = o->amount * rate + {i};\n    if (total > 100) {\n        total -= 10;\n    }\n    return total;\n}\n\n",
        stmt: "    int value_{i} = compute_total(items, {i}) + adjust(value, rate);\n",
        big_open: "int process_everything(struct item *items, int rate) {\n    int value = 0;\n",
        big_close: "    return 0;\n}\n\n",
    },
    Lang {
        name: "cpp",
        file: "m.cpp",
        small: "int helper_{i}(const Order& o, int rate) {\n    int total = o.amount * rate + {i};\n    if (total > 100) {\n        total -= 10;\n    }\n    return total;\n}\n\n",
        stmt: "    auto value_{i} = compute_total(items, {i}) + adjust(value, rate);\n",
        big_open: "std::vector<Item> process_everything(std::vector<Item> items, int rate) {\n    int value = 0;\n",
        big_close: "    return items;\n}\n\n",
    },
    Lang {
        name: "csharp",
        file: "M.cs",
        small: "    static int Helper{i}(Order order, int rate) {\n        int total = order.Amount * rate + {i};\n        if (total > 100) {\n            total -= 10;\n        }\n        return total;\n    }\n\n",
        stmt: "        int value{i} = ComputeTotal(items, {i}) + Adjust(value, rate);\n",
        big_open: "class M {\n    static List<Item> ProcessEverything(List<Item> items, int rate) {\n        int value = 0;\n",
        big_close: "        return items;\n    }\n",
    },
];

/// The file: an oversized function first (120 statements, about 2,000 tokens), then 60 small
/// definitions. Java and C# close their class at the end.
fn source(l: &Lang) -> String {
    let mut s = String::from(l.big_open);
    for i in 0..120 {
        s.push_str(&l.stmt.replace("{i}", &i.to_string()));
    }
    s.push_str(l.big_close);
    s.push('\n');
    for i in 0..60 {
        s.push_str(&l.small.replace("{i}", &i.to_string()));
    }
    if matches!(l.name, "java" | "csharp") {
        s.push_str("}\n");
    }
    s
}

/// Node kinds that are statements or declarations: a boundary inside one is a cut.
fn statement_like(kind: &str) -> bool {
    [
        "statement",
        "declaration",
        "definition",
        "_item",
        "declarator",
        "assignment",
        "property",
    ]
    .iter()
    .any(|k| kind.contains(k))
        && !kind.contains("list")
        && !kind.ends_with("_body")
}

fn smallest_spanning<'t>(node: tree_sitter::Node<'t>, b: usize) -> Option<tree_sitter::Node<'t>> {
    let mut best = None;
    let mut cur = node;
    loop {
        if cur.start_byte() < b && b < cur.end_byte() {
            best = Some(cur);
        }
        let mut c = cur.walk();
        let Some(next) = cur
            .children(&mut c)
            .find(|ch| ch.start_byte() < b && b < ch.end_byte())
        else {
            break;
        };
        cur = next;
    }
    best
}

/// Every statement-like node strictly spanning `b`, innermost last.
fn spanning<'t>(root: tree_sitter::Node<'t>, b: usize) -> Vec<tree_sitter::Node<'t>> {
    let mut out = Vec::new();
    let mut cur = root;
    loop {
        if cur.start_byte() < b && b < cur.end_byte() && cur.is_named() {
            out.push(cur);
        }
        let mut c = cur.walk();
        let Some(next) = cur
            .children(&mut c)
            .find(|ch| ch.start_byte() < b && b < ch.end_byte())
        else {
            break;
        };
        cur = next;
    }
    let _ = smallest_spanning;
    out
}

fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden-chunks")
}

#[test]
fn tier_1_languages_chunk_within_the_window_without_cutting_statements() {
    let sizes = Sizes::default();
    let reg = Registry::builtin();
    let update = std::env::var_os("UPDATE_GOLDEN").is_some();
    let mut failures = Vec::new();
    for l in &LANGS {
        let src = source(l);
        let bytes = src.as_bytes();
        let lang = reg
            .get(l.name)
            .unwrap_or_else(|| panic!("{} is not registered", l.name));
        assert_eq!(lang.tier, 1, "{}", l.name);
        let facts = run_job(&Job {
            path: l.file.into(),
            language: Some(l.name.into()),
            bytes: bytes.to_vec(),
            occurrences: false,
            timeout_ms: 10_000,
        })
        .unwrap();
        let chunks = &facts.chunks;
        assert!(chunks.len() > 4, "{}: {} chunks", l.name, chunks.len());
        // Tiles: from 0 to the end, contiguous.
        assert_eq!(chunks[0].start, 0, "{}", l.name);
        assert_eq!(chunks.last().unwrap().end as usize, bytes.len(), "{}", l.name);
        assert!(chunks.windows(2).all(|w| w[0].end == w[1].start), "{}", l.name);
        assert!(
            chunks.iter().all(|c| c.kind == ChunkKind::Syntax),
            "{}: no windows needed",
            l.name
        );
        // Within the size window.
        let t: Vec<usize> = chunks
            .iter()
            .map(|c| tokens(&bytes[c.start as usize..c.end as usize]))
            .collect();
        for (i, n) in t.iter().enumerate() {
            assert!(*n <= sizes.max, "{} chunk {i}: {n} tokens", l.name);
            if *n < sizes.min {
                let fits_prev = i > 0 && t[i - 1] + n <= sizes.max;
                let fits_next = i + 1 < t.len() && t[i + 1] + n <= sizes.max;
                assert!(
                    !fits_prev && !fits_next,
                    "{} chunk {i}: {n} tokens could have merged",
                    l.name
                );
            }
        }
        // No boundary inside a statement or declaration that fits in a chunk.
        let grammar = cerag_parse::grammars::grammar(lang.grammar.as_deref().unwrap()).unwrap();
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&(grammar.language)()).unwrap();
        let tree = parser.parse(bytes, None).unwrap();
        for c in &chunks[..chunks.len() - 1] {
            let b = c.end as usize;
            for n in spanning(tree.root_node(), b) {
                let size = tokens(&bytes[n.start_byte()..n.end_byte()]);
                if statement_like(n.kind()) && size <= sizes.max {
                    let line = src[..b].lines().count();
                    failures.push(format!(
                        "{}: boundary at line {line} cuts a {} of {size} tokens",
                        l.name,
                        n.kind()
                    ));
                }
            }
        }
        // Golden summary: lines, tokens.
        let summary: String = chunks
            .iter()
            .zip(&t)
            .map(|(c, n)| {
                let first = src[..c.start as usize].lines().count() + 1;
                let last = src[..c.end as usize].trim_end().lines().count();
                format!("{first}-{last} {n}\n")
            })
            .collect();
        let path = golden_dir().join(format!("{}.txt", l.name));
        if update {
            std::fs::create_dir_all(golden_dir()).unwrap();
            std::fs::write(&path, &summary).unwrap();
        } else {
            let want = std::fs::read_to_string(&path).unwrap_or_default();
            assert_eq!(
                summary, want,
                "{}: chunks changed; review and rerun with UPDATE_GOLDEN=1",
                l.name
            );
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn files_without_a_grammar_chunk_from_their_text() {
    // Documentation has no grammar: it is chunked from its text, at headings.
    let md = "# Title\n\nIntro.\n\n".to_string() + &"## Part\n\nSome words here.\n\n".repeat(200);
    let set = cerag_chunk::chunk_set("blob", md.as_bytes(), None, true, &Sizes::default());
    assert!(set.chunks.len() > 1);
    assert!(
        set.chunks
            .iter()
            .all(|c| c.tokens as usize <= Sizes::default().max)
    );
    assert!(
        md[set.chunks[1].start as usize..].starts_with("## Part"),
        "sections start at headings"
    );
}
