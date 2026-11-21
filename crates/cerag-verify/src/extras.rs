//! Report extras: error distillation (VER-107), the public API surface diff (VER-013) and
//! near-duplicate code (VER-014).

use serde::Serialize;

/// A distilled failure: the lines that matter, bounded, with the full log by reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Distilled {
    /// The excerpt.
    pub excerpt: String,
    /// Lines in the full log.
    pub lines: usize,
    /// Where the full log is (a path, with the BLAKE3 hash of its content).
    pub log: String,
}

const SIGNALS: &[&str] = &[
    "error",
    "Error",
    "FAIL",
    "FAILED",
    "failed",
    "panicked",
    "Traceback",
    "assert",
    "Assertion",
    "expected",
    "Expected",
    "not ok",
    "✖",
    "Exception",
    "undefined",
    "cannot find",
];

/// Picks the lines of a log that explain a failure: lines with error signals and two lines of
/// context around each, then the final lines; at most `max_lines` lines and `max_bytes` bytes.
pub fn distill(log: &str, log_ref: &str, max_lines: usize, max_bytes: usize) -> Distilled {
    let lines: Vec<&str> = log.lines().collect();
    let mut keep = vec![false; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        if SIGNALS.iter().any(|s| l.contains(s)) {
            for k in keep
                .iter_mut()
                .take((i + 3).min(lines.len()))
                .skip(i.saturating_sub(2))
            {
                *k = true;
            }
        }
    }
    for k in keep.iter_mut().skip(lines.len().saturating_sub(5)) {
        *k = true;
    }
    let mut out = String::new();
    let mut n = 0;
    let mut gap = false;
    for (i, l) in lines.iter().enumerate() {
        if !keep[i] {
            gap = true;
            continue;
        }
        if gap && !out.is_empty() {
            out.push_str("…\n");
        }
        gap = false;
        if n >= max_lines || out.len() + l.len() + 1 > max_bytes {
            out.push_str("[… truncated; see the full log …]\n");
            break;
        }
        out.push_str(l);
        out.push('\n');
        n += 1;
    }
    Distilled {
        excerpt: out,
        lines: lines.len(),
        log: log_ref.into(),
    }
}

/// A public API change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApiChange {
    /// File.
    pub path: String,
    /// The symbol.
    pub symbol: String,
    /// `removed`, `changed` or `added`.
    pub change: String,
    /// Breaking (removed or changed signature).
    pub breaking: bool,
    /// Signature before.
    pub before: Option<String>,
    /// Signature after.
    pub after: Option<String>,
}

/// Exported symbols and their signatures, by language convention: Python top-level `def` and
/// `class` without a leading underscore, Rust `pub` items, JavaScript and TypeScript `export`s,
/// Go capitalised functions and types.
pub fn exports(path: &str, text: &str) -> Vec<(String, String)> {
    let ext = path.rsplit('.').next().unwrap_or("");
    let mut out = Vec::new();
    for l in text.lines() {
        let sig = l.trim_end().trim_end_matches(['{', ':']).trim_end().to_string();
        let name_of = |r: &str| {
            r.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect::<String>()
        };
        let name = match ext {
            "py" if !l.starts_with(' ') && !l.starts_with('\t') => l
                .strip_prefix("def ")
                .or_else(|| l.strip_prefix("async def "))
                .or_else(|| l.strip_prefix("class "))
                .map(name_of)
                .filter(|n| !n.starts_with('_')),
            "rs" => {
                let t = l.trim_start();
                [
                    "pub fn ",
                    "pub async fn ",
                    "pub struct ",
                    "pub enum ",
                    "pub trait ",
                    "pub const ",
                    "pub type ",
                ]
                .iter()
                .find_map(|p| t.strip_prefix(p))
                .map(name_of)
            }
            "js" | "ts" | "mjs" | "jsx" | "tsx" => l.strip_prefix("export ").map(|r| {
                let r = r.trim_start_matches("default ").trim_start_matches("async ");
                let r = ["function ", "class ", "const ", "let ", "interface ", "type "]
                    .iter()
                    .find_map(|p| r.strip_prefix(p))
                    .unwrap_or(r);
                name_of(r)
            }),
            "go" => l
                .strip_prefix("func ")
                .map(|r| {
                    name_of(
                        r.trim_start_matches(|c| c != ')' && r.starts_with('('))
                            .trim_start_matches(") "),
                    )
                })
                .filter(|n| n.chars().next().is_some_and(char::is_uppercase)),
            _ => None,
        };
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            out.push((n, sig));
        }
    }
    out
}

/// The API diff of one file.
pub fn api_diff(path: &str, old: Option<&str>, new: Option<&str>) -> Vec<ApiChange> {
    let (o, n) = (
        old.map(|t| exports(path, t)).unwrap_or_default(),
        new.map(|t| exports(path, t)).unwrap_or_default(),
    );
    let mut out = Vec::new();
    for (name, sig) in &o {
        match n.iter().find(|(x, _)| x == name) {
            None => out.push(ApiChange {
                path: path.into(),
                symbol: name.clone(),
                change: "removed".into(),
                breaking: true,
                before: Some(sig.clone()),
                after: None,
            }),
            Some((_, s2)) if s2 != sig => out.push(ApiChange {
                path: path.into(),
                symbol: name.clone(),
                change: "changed".into(),
                breaking: true,
                before: Some(sig.clone()),
                after: Some(s2.clone()),
            }),
            _ => {}
        }
    }
    for (name, sig) in &n {
        if !o.iter().any(|(x, _)| x == name) {
            out.push(ApiChange {
                path: path.into(),
                symbol: name.clone(),
                change: "added".into(),
                breaking: false,
                before: None,
                after: Some(sig.clone()),
            });
        }
    }
    out
}

/// A block of added code that near-duplicates existing code.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Duplicate {
    /// Where it was added: `path:start-end`.
    pub added: String,
    /// The existing code it resembles: `path:start-end`, a citation.
    pub existing: String,
    /// Share of the added block's two-line shingles found in the existing code.
    pub similarity: f64,
}

fn norm(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn shingles(lines: &[String]) -> Vec<u64> {
    lines
        .windows(2)
        .map(|w| {
            let h = blake3::hash(w.join("\n").as_bytes());
            u64::from_le_bytes(h.as_bytes()[..8].try_into().unwrap_or([0; 8]))
        })
        .collect()
}

/// Added blocks of at least `min_lines` significant lines that share at least 80% of their
/// two-line shingles with code in `existing` (path and text pairs, excluding the added file).
pub fn near_duplicates(
    added: &[(String, usize, Vec<String>)],
    existing: &[(String, String)],
    min_lines: usize,
) -> Vec<Duplicate> {
    let mut out = Vec::new();
    for (path, start, block) in added {
        let sig: Vec<String> = block.iter().map(|l| norm(l)).filter(|l| l.len() > 2).collect();
        if sig.len() < min_lines {
            continue;
        }
        let a = shingles(&sig);
        if a.is_empty() {
            continue;
        }
        for (epath, text) in existing {
            if epath == path {
                continue;
            }
            let lines: Vec<(usize, String)> = text
                .lines()
                .enumerate()
                .map(|(i, l)| (i + 1, norm(l)))
                .filter(|(_, l)| l.len() > 2)
                .collect();
            let all: Vec<String> = lines.iter().map(|(_, l)| l.clone()).collect();
            let e = shingles(&all);
            let hits = a.iter().filter(|h| e.contains(h)).count();
            let sim = hits as f64 / a.len() as f64;
            if sim >= 0.8 {
                // Locate the first matching shingle for the citation.
                let first = e.iter().position(|h| a.contains(h)).unwrap_or(0);
                let (s, z) = (
                    lines.get(first).map(|x| x.0).unwrap_or(1),
                    lines
                        .get((first + sig.len()).min(lines.len()) - 1)
                        .map(|x| x.0)
                        .unwrap_or(1),
                );
                out.push(Duplicate {
                    added: format!("{path}:{start}-{}", start + block.len() - 1),
                    existing: format!("{epath}:{s}-{z}"),
                    similarity: (sim * 100.0).round() / 100.0,
                });
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_distilled_and_bounded() {
        let mut log = String::new();
        for i in 0..200 {
            log.push_str(&format!("collecting module {i}\n"));
        }
        log.push_str("Traceback (most recent call last):\n  File \"m.py\", line 3\nAssertionError: 1 != 2\n");
        for i in 0..50 {
            log.push_str(&format!("noise {i}\n"));
        }
        log.push_str("FAILED (failures=1)\n");
        let d = distill(&log, "logs/run.log#abc", 40, 4096);
        assert!(d.excerpt.contains("AssertionError: 1 != 2") && d.excerpt.contains("FAILED (failures=1)"));
        assert!(!d.excerpt.contains("collecting module 3\n"));
        assert!(d.excerpt.lines().count() <= 41);
        assert_eq!(d.lines, 254);
    }

    #[test]
    fn api_changes_are_found() {
        let old = "def parse(text):\n    pass\n\ndef _helper():\n    pass\n\nclass Reader:\n    pass\n";
        let new = "def parse(text, strict=False):\n    pass\n\ndef render(x):\n    pass\n";
        let d = api_diff("m.py", Some(old), Some(new));
        let ch: Vec<(&str, &str, bool)> = d
            .iter()
            .map(|c| (c.symbol.as_str(), c.change.as_str(), c.breaking))
            .collect();
        assert_eq!(
            ch,
            [
                ("parse", "changed", true),
                ("Reader", "removed", true),
                ("render", "added", false)
            ]
        );
        assert_eq!(
            exports("lib.rs", "pub fn a(x: u8) -> u8 {\nfn b() {}\npub struct S;\n")
                .iter()
                .map(|e| e.0.as_str())
                .collect::<Vec<_>>(),
            ["a", "S"]
        );
    }

    #[test]
    fn copied_blocks_are_reported_with_a_citation() {
        let existing = "def total(items):\n    s = 0\n    for i in items:\n        if i.ok:\n            s += i.price * i.qty\n    return s\n".to_string();
        let block: Vec<String> = [
            "def total2(items):",
            "    s = 0",
            "    for i in items:",
            "        if i.ok:",
            "            s += i.price * i.qty",
            "    return s",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let d = near_duplicates(&[("b.py".into(), 10, block)], &[("a.py".into(), existing)], 5);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].added, "b.py:10-15");
        assert!(d[0].existing.starts_with("a.py:"));
    }
}
