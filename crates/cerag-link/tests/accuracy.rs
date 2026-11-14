//! Graph accuracy on annotated fixtures, per Tier 1 language (BP-14 exit criterion: accuracy measured
//! for all Tier 1 languages; BP-21 measures it on real repositories).
//!
//! Each fixture is a small multi-file project. A reference site is annotated on its line:
//! - `@link path#Qualified` (or `@link path` for a module): must be a `resolved` edge;
//! - `@cand path#Qualified`: must be among the edges (any tier; usually a candidate set);
//! - `@none`: no `resolved` edge to a symbol may start on that line.
//!
//! Precision counts every `resolved` edge to a symbol that starts on an annotated line; it is correct
//! when its target is annotated. Recall counts annotated targets found.

mod common;

use cerag_cas::MemoryStore;
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};
use std::collections::BTreeSet;

#[derive(Debug, Default, Clone, Copy)]
struct Score {
    sites: u32,
    link_expected: u32,
    link_found: u32,
    cand_expected: u32,
    cand_found: u32,
    resolved_on_lines: u32,
    resolved_correct: u32,
}

impl Score {
    fn precision(&self) -> f64 {
        if self.resolved_on_lines == 0 {
            1.0
        } else {
            self.resolved_correct as f64 / self.resolved_on_lines as f64
        }
    }
    fn recall(&self) -> f64 {
        if self.link_expected == 0 {
            1.0
        } else {
            self.link_found as f64 / self.link_expected as f64
        }
    }
    fn cand_recall(&self) -> f64 {
        if self.cand_expected == 0 {
            1.0
        } else {
            self.cand_found as f64 / self.cand_expected as f64
        }
    }
}

fn label(t: &LinkTable, n: u32) -> String {
    match t.node_kind(n) {
        NodeKind::File => t.node_path(n).to_string(),
        NodeKind::Symbol(_) => format!("{}#{}", t.node_path(n), t.nodes.qualified[n as usize]),
    }
}

fn score(lang: &str) -> (Score, Vec<String>) {
    let files = common::fixture(lang);
    let store = MemoryStore::new();
    let report = common::link_files(&store, &files);
    let t = &report.table;
    let mut s = Score::default();
    let mut misses = Vec::new();
    let uses = [
        EdgeKind::Calls,
        EdgeKind::Instantiates,
        EdgeKind::References,
        EdgeKind::Imports,
    ];
    for (path, src) in &files {
        let Some(fi) = t.files.iter().position(|p| p == path) else {
            continue;
        };
        for (ln, line) in src.lines().enumerate() {
            let line_no = ln as u32 + 1;
            // Markers on the line, each with the text up to the next marker.
            let mut marks: Vec<(usize, &str)> = Vec::new();
            for m in ["@link", "@cand", "@none"] {
                let mut from = 0;
                while let Some(i) = line[from..].find(m) {
                    marks.push((from + i, m));
                    from += i + m.len();
                }
            }
            if marks.is_empty() {
                continue;
            }
            marks.sort();
            s.sites += 1;
            let mut wanted: Vec<(&str, String)> = Vec::new();
            for (k, (i, m)) in marks.iter().enumerate() {
                let end = marks.get(k + 1).map(|x| x.0).unwrap_or(line.len());
                for t in line[i + m.len()..end].split(',') {
                    let t = t.trim();
                    if !t.is_empty() {
                        wanted.push((m, t.to_string()));
                    }
                }
            }
            // Any target named on the line is a correct resolved target.
            let expected: BTreeSet<String> = wanted.iter().map(|(_, t)| t.clone()).collect();
            let on_line: Vec<_> = (0..t.edges.src.len() as u32)
                .map(|e| t.edge(e))
                .filter(|e| e.file == fi as u32 && e.line == line_no && uses.contains(&e.kind))
                .collect();
            let resolved: BTreeSet<String> = on_line
                .iter()
                .filter(|e| e.tier >= Tier::Resolved)
                .map(|e| label(t, e.dst))
                .collect();
            let any: BTreeSet<String> = on_line.iter().map(|e| label(t, e.dst)).collect();
            for r in &resolved {
                if r.contains('#') || expected.contains(r) {
                    s.resolved_on_lines += 1;
                    if expected.contains(r) {
                        s.resolved_correct += 1;
                    } else {
                        misses.push(format!("{path}:{line_no}: wrong resolved target {r}"));
                    }
                }
            }
            for (kind, e) in &wanted {
                match *kind {
                    "@link" => {
                        s.link_expected += 1;
                        if resolved.contains(e) {
                            s.link_found += 1;
                        } else {
                            misses.push(format!(
                                "{path}:{line_no}: missing {e} (got resolved {resolved:?}, any {any:?})"
                            ));
                        }
                    }
                    "@cand" => {
                        s.cand_expected += 1;
                        if any.contains(e) {
                            s.cand_found += 1;
                        } else {
                            misses.push(format!("{path}:{line_no}: missing candidate {e} (got {any:?})"));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    (s, misses)
}

/// Every Tier 1 language: TypeScript, JavaScript, Python, Java, Kotlin, Go, Rust, C, C++, C#.
const LANGS: [&str; 10] = [
    "python",
    "typescript",
    "javascript",
    "java",
    "kotlin",
    "go",
    "rust",
    "c",
    "cpp",
    "csharp",
];

#[test]
fn accuracy_on_annotated_fixtures() {
    let mut failures = Vec::new();
    println!("| Language | Sites | Resolved precision | Resolved recall | Candidate recall |");
    println!("|---|---|---|---|---|");
    for lang in LANGS {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(lang);
        if !dir.exists() {
            failures.push(format!("{lang}: no fixture"));
            continue;
        }
        let (s, misses) = score(lang);
        println!(
            "| {lang} | {} | {:.3} ({}/{}) | {:.3} ({}/{}) | {:.3} ({}/{}) |",
            s.sites,
            s.precision(),
            s.resolved_correct,
            s.resolved_on_lines,
            s.recall(),
            s.link_found,
            s.link_expected,
            s.cand_recall(),
            s.cand_found,
            s.cand_expected
        );
        for m in &misses {
            println!("    {m}");
        }
        if s.sites < 8 || s.precision() < 0.9 || s.recall() < 0.85 || s.cand_recall() < 0.8 {
            failures.push(format!("{lang}: {s:?}"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
