//! `ContentView`: the only way file content leaves the index plane (ING-080, SEC-013, SEC-034).
//!
//! A view is built from decoded text, its scan and its classes. Building one fails closed: sensitive,
//! binary, ignored and unscanned files, and text whose length does not match its scan, give
//! [`Withheld`]. Rendering replaces every secret range with a marker while keeping line structure,
//! shows invisible and bidirectional characters as `⟦U+XXXX⟧`, and truncates long lines with a marker
//! (ING-014). Snippets, `open`, embeddings, prompts and logs all go through it.

use crate::class::{self, ClassSet};
use crate::scan::ScanResult;
use crate::unicode;

/// Why content was not returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Withheld {
    /// The file is ignored.
    Ignored,
    /// The file is sensitive by name; content never leaves the index plane.
    Sensitive,
    /// The file is binary or a Git LFS pointer.
    Binary,
    /// The scan was incomplete or missing, so secrets may be unredacted.
    Unscanned,
    /// The text does not match the scan it was given.
    Mismatch,
}

impl std::fmt::Display for Withheld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Withheld::Ignored => "content withheld: the file is ignored",
            Withheld::Sensitive => "content withheld: the file is sensitive (path only)",
            Withheld::Binary => "content withheld: the file is binary",
            Withheld::Unscanned => "content withheld: the file was not fully scanned",
            Withheld::Mismatch => "content withheld: the text does not match its scan",
        })
    }
}

/// Rendering options.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// Show hazardous characters as `⟦U+XXXX⟧`. Default true.
    pub reveal_invisible: bool,
    /// Truncate lines longer than this many characters, with a marker. Default 2,000.
    pub max_line_chars: usize,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            reveal_invisible: true,
            max_line_chars: 2000,
        }
    }
}

/// Redaction marker for a secret range.
pub fn marker(rule: &str) -> String {
    format!("\u{27E6}redacted:{rule}\u{27E7}")
}

/// Redacted, display-safe access to one file's text.
#[derive(Debug)]
pub struct ContentView<'a> {
    text: &'a str,
    ranges: Vec<(usize, usize, &'a str)>,
}

impl<'a> ContentView<'a> {
    /// Builds a view, or says why content is withheld.
    pub fn new(text: &'a str, scan: &'a ScanResult, classes: ClassSet) -> Result<Self, Withheld> {
        if classes.has(class::IGNORED) {
            return Err(Withheld::Ignored);
        }
        if classes.has(class::SENSITIVE) {
            return Err(Withheld::Sensitive);
        }
        if classes.any(class::BINARY | class::LFS_POINTER) {
            return Err(Withheld::Binary);
        }
        if classes.has(class::UNSCANNED) || !scan.complete {
            return Err(Withheld::Unscanned);
        }
        if text.len() as u64 != scan.text_len {
            return Err(Withheld::Mismatch);
        }
        // Merge overlapping ranges; snap to character boundaries outward.
        let mut sorted: Vec<(usize, usize, &str)> = scan
            .secrets
            .iter()
            .map(|s| (s.start as usize, s.end as usize, s.rule.as_str()))
            .collect();
        // A detected secret's value is masked wherever it occurs, not only where a rule matched it: the
        // same token glued to other text (`YYxoxp-…`) fails a rule's word boundary but is still the
        // secret (found by the nightly fuzz run, 2026-11-19).
        let mut values: Vec<(&str, &str)> = Vec::new();
        for &(s, e, rule) in &sorted {
            if let Some(v) = text.get(s..e)
                && v.len() >= 8
                && !values.iter().any(|(x, _)| *x == v)
            {
                values.push((v, rule));
            }
        }
        for (v, rule) in values {
            for (at, _) in text.match_indices(v) {
                if !sorted.iter().any(|&(s, e, _)| s <= at && at + v.len() <= e) {
                    sorted.push((at, at + v.len(), rule));
                }
            }
        }
        sorted.sort();
        let mut ranges: Vec<(usize, usize, &str)> = Vec::new();
        for (mut s, mut e, rule) in sorted {
            if e > text.len() || s > e {
                return Err(Withheld::Mismatch);
            }
            while !text.is_char_boundary(s) {
                s -= 1;
            }
            while !text.is_char_boundary(e) {
                e += 1;
            }
            match ranges.last_mut() {
                Some(last) if s <= last.1 => last.1 = last.1.max(e),
                _ => ranges.push((s, e, rule)),
            }
        }
        Ok(Self { text, ranges })
    }

    /// The whole file, rendered. Has exactly as many lines as the text.
    pub fn render(&self, opts: &RenderOptions) -> String {
        let mut redacted = String::with_capacity(self.text.len());
        let mut pos = 0;
        for &(s, e, rule) in &self.ranges {
            push_visible(&mut redacted, &self.text[pos..s], pos, opts);
            redacted.push_str(&marker(rule));
            for _ in self.text[s..e].matches('\n') {
                redacted.push('\n');
            }
            pos = e;
        }
        push_visible(&mut redacted, &self.text[pos..], pos, opts);
        let mut out = String::with_capacity(redacted.len());
        for (i, line) in redacted.split('\n').enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let n = line.chars().count();
            if n > opts.max_line_chars {
                out.extend(line.chars().take(opts.max_line_chars));
                out.push_str(&format!(" \u{27E6}line truncated: {n} chars\u{27E7}"));
            } else {
                out.push_str(line);
            }
        }
        out
    }

    /// Lines `first..=last` (1-based, clamped), rendered.
    pub fn render_lines(&self, first: usize, last: usize, opts: &RenderOptions) -> String {
        let all = self.render(opts);
        let first = first.max(1);
        all.split('\n')
            .skip(first - 1)
            .take(last.saturating_sub(first) + 1)
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Number of redacted ranges after merging.
    pub fn redactions(&self) -> usize {
        self.ranges.len()
    }
}

fn push_visible(out: &mut String, s: &str, base: usize, opts: &RenderOptions) {
    if !opts.reveal_invisible || s.is_ascii() {
        out.push_str(s);
        return;
    }
    for (i, c) in s.char_indices() {
        if unicode::hazard(c, base + i).is_some() {
            out.push_str(&unicode::visible(c));
        } else {
            out.push(c);
        }
    }
}
