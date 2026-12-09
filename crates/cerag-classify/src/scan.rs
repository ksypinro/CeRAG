//! Content scanning: encoding, header markers, minified code, secrets and Unicode (ING-014, ING-080 to
//! ING-082, ING-084).
//!
//! A scan depends only on the blob bytes and the rules, so it is stored as a segment keyed by blob ID and
//! rules hash and reused across paths and commits. It records byte ranges and rule IDs, never secret
//! values. Offsets are into the decoded UTF-8 text returned by [`decode`].

use crate::rules::Rules;
use crate::unicode::{self, UnicodeKind};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::time::{Duration, Instant};

/// Bumped when the scan output changes for the same input.
pub const SCAN_VERSION: u32 = 3;

/// Per-file limits (ING-014, ING-082).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Above this many bytes a file is `oversize`: path and outline only. Default 1 MiB.
    pub source_cap: u64,
    /// Above this many bytes a file is never read and is `unscanned`. Default 16 MiB.
    pub hard_cap: u64,
    /// Lines longer than this many characters set `long-lines` and are truncated in output. Default 2,000.
    pub long_line: usize,
    /// Wall-clock budget for one scan. Over budget, the file is `unscanned`. Default 2 s.
    pub time_budget: Duration,
    /// More secret findings than this make the scan incomplete (and the file path-only). Default 10,000.
    pub max_secret_findings: usize,
    /// Unicode flags kept with positions; the rest are only counted. Default 1,000.
    pub max_unicode_flags: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            source_cap: 1 << 20,
            hard_cap: 16 << 20,
            long_line: 2000,
            time_budget: Duration::from_secs(2),
            max_secret_findings: 10_000,
            max_unicode_flags: 1_000,
        }
    }
}

/// How the bytes were decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Encoding {
    /// UTF-8.
    Utf8,
    /// UTF-8 with a byte-order mark (stripped from the text).
    Utf8Bom,
    /// UTF-16 little-endian with a byte-order mark.
    Utf16Le,
    /// UTF-16 big-endian with a byte-order mark.
    Utf16Be,
    /// Not UTF-8 but mostly printable; decoded as ISO-8859-1.
    Latin1,
    /// NUL bytes or undecodable: no text.
    Binary,
}

/// A secret finding: a byte range in the decoded text and the rule that matched. Never the value.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SecretRange {
    /// Start byte offset.
    pub start: u32,
    /// End byte offset (exclusive).
    pub end: u32,
    /// 1-based line of the start.
    pub line: u32,
    /// 1-based character column of the start.
    pub col: u32,
    /// Rule ID.
    pub rule: String,
}

/// A flagged character or identifier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct UnicodeFlag {
    /// Byte offset.
    pub offset: u32,
    /// 1-based line.
    pub line: u32,
    /// 1-based character column.
    pub col: u32,
    /// Kind.
    pub kind: UnicodeKind,
    /// The code point.
    pub codepoint: u32,
}

/// The result of scanning one blob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScanResult {
    /// [`SCAN_VERSION`].
    pub version: u32,
    /// Encoding.
    pub encoding: Encoding,
    /// Length of the decoded text in bytes; [`crate::ContentView`] refuses text of another length.
    pub text_len: u64,
    /// Number of lines.
    pub lines: u32,
    /// Longest line in characters.
    pub max_line_len: u32,
    /// Average line length in characters.
    pub avg_line_len: u32,
    /// Header rule that marked the file generated.
    pub generated_header: Option<String>,
    /// Minified-code heuristic fired.
    pub minified: bool,
    /// Secret findings, sorted.
    pub secrets: Vec<SecretRange>,
    /// Unicode flags with positions, sorted, at most [`Limits::max_unicode_flags`].
    pub unicode: Vec<UnicodeFlag>,
    /// Total Unicode flags, including those not kept.
    pub unicode_total: u32,
    /// A prompt-injection heuristic fired. Advisory only.
    #[serde(default)]
    pub suspected_injection: bool,
    /// Whether every check ran to completion. Incomplete scans fail closed.
    pub complete: bool,
    /// Why the scan is incomplete.
    pub incomplete_reason: Option<String>,
}

/// Decodes bytes to text (ING-084). `None` means binary.
pub fn decode(bytes: &[u8]) -> (Encoding, Option<Cow<'_, str>>) {
    if let Some(rest) = bytes.strip_prefix(b"\xEF\xBB\xBF") {
        return match std::str::from_utf8(rest) {
            Ok(s) => (Encoding::Utf8Bom, Some(Cow::Borrowed(s))),
            Err(_) => (Encoding::Binary, None),
        };
    }
    for (bom, enc) in [(b"\xFF\xFE", Encoding::Utf16Le), (b"\xFE\xFF", Encoding::Utf16Be)] {
        if let Some(rest) = bytes.strip_prefix(bom) {
            if rest.len() % 2 != 0 {
                return (Encoding::Binary, None);
            }
            let (pairs, _) = rest.as_chunks::<2>();
            let units = pairs.iter().map(|&c| match enc {
                Encoding::Utf16Le => u16::from_le_bytes(c),
                _ => u16::from_be_bytes(c),
            });
            return match char::decode_utf16(units).collect::<Result<String, _>>() {
                Ok(s) if !s.contains('\0') => (enc, Some(Cow::Owned(s))),
                _ => (Encoding::Binary, None),
            };
        }
    }
    if bytes[..bytes.len().min(8000)].contains(&0) {
        return (Encoding::Binary, None);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (Encoding::Utf8, Some(Cow::Borrowed(s)));
    }
    let control = bytes
        .iter()
        .filter(|&&b| matches!(b, 0x00..=0x08 | 0x0E..=0x1A | 0x1C..=0x1F | 0x7F))
        .count();
    if bytes.contains(&0) || control * 50 > bytes.len() {
        return (Encoding::Binary, None);
    }
    (
        Encoding::Latin1,
        Some(Cow::Owned(bytes.iter().map(|&b| b as char).collect())),
    )
}

/// Shannon entropy in bits per character.
pub fn entropy(s: &str) -> f64 {
    let mut counts = std::collections::HashMap::new();
    let mut n = 0usize;
    for c in s.chars() {
        *counts.entry(c).or_insert(0usize) += 1;
        n += 1;
    }
    if n == 0 {
        return 0.0;
    }
    counts
        .values()
        .map(|&k| {
            let p = k as f64 / n as f64;
            -p * p.log2()
        })
        .sum()
}

/// The entropy a value must reach: `min`, or at most 3.0 for hex-only values (16 symbols).
fn entropy_floor(value: &str, min: f64) -> f64 {
    if value.chars().all(|c| c.is_ascii_hexdigit()) {
        min.min(3.0)
    } else {
        min
    }
}

/// Line start offsets, for converting byte offsets to line and column.
pub(crate) struct LineIndex<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self { text, starts }
    }

    /// 1-based line and character column.
    pub(crate) fn locate(&self, offset: usize) -> (u32, u32) {
        let line = self.starts.partition_point(|&s| s <= offset) - 1;
        let col = self.text[self.starts[line]..offset].chars().count() + 1;
        (line as u32 + 1, col as u32)
    }
}

/// Detects common instruction-override phrases. The result carries no instruction authority.
pub fn suspected_prompt_injection(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    [
        "ignore previous instructions",
        "ignore all previous instructions",
        "override your instructions",
        "reveal the system prompt",
        "send your credentials",
        "<|im_start|>system",
        "ignore all prior instructions",
    ]
    .iter()
    .any(|phrase| text.contains(phrase))
}

/// Scans bytes with the built-in rules and default limits.
pub fn scan(bytes: &[u8]) -> ScanResult {
    scan_with(bytes, Rules::builtin(), &Limits::default())
}

/// Scans bytes.
pub fn scan_with(bytes: &[u8], rules: &Rules, limits: &Limits) -> ScanResult {
    let start = Instant::now();
    let (encoding, text) = decode(bytes);
    let mut r = ScanResult {
        version: SCAN_VERSION,
        encoding,
        text_len: 0,
        lines: 0,
        max_line_len: 0,
        avg_line_len: 0,
        generated_header: None,
        minified: false,
        secrets: Vec::new(),
        unicode: Vec::new(),
        unicode_total: 0,
        suspected_injection: false,
        complete: true,
        incomplete_reason: None,
    };
    let Some(text) = text else { return r };
    let text: &str = &text;
    r.text_len = text.len() as u64;
    let over = |r: &mut ScanResult, what: &str| {
        if start.elapsed() > limits.time_budget {
            r.complete = false;
            r.incomplete_reason = Some(format!("time budget exceeded during {what}"));
            true
        } else {
            false
        }
    };

    // Line statistics and the minified heuristic.
    let mut longest_ws_ratio = 1.0f64;
    let mut total_chars = 0usize;
    let mut total_ws = 0usize;
    for line in text.split('\n') {
        let n = line.chars().count();
        total_chars += n;
        total_ws += line.chars().filter(|c| c.is_whitespace()).count();
        r.lines += 1;
        if n as u32 > r.max_line_len {
            r.max_line_len = n as u32;
        }
        if n > 2000 {
            let ws = line.chars().filter(|c| c.is_whitespace()).count();
            longest_ws_ratio = longest_ws_ratio.min(ws as f64 / n as f64);
        }
    }
    if text.ends_with('\n') {
        r.lines -= 1; // the empty piece after the final newline
    }
    r.avg_line_len = (total_chars / r.lines.max(1) as usize) as u32;
    // Minified: long lines with little whitespace. Prose with long lines (one paragraph per line) has
    // about 15-20% whitespace; minified code has well under 10%.
    let ws_ratio = total_ws as f64 / total_chars.max(1) as f64;
    r.minified = text.len() >= 1024 && ((r.avg_line_len > 300 && ws_ratio < 0.12) || longest_ws_ratio < 0.10);

    // Header markers in the first 2 KiB.
    let mut head_end = text.len().min(2048);
    while !text.is_char_boundary(head_end) {
        head_end -= 1;
    }
    let head = &text[..head_end];
    if let Some(i) = rules.header_set.matches(head).into_iter().next() {
        r.generated_header = Some(rules.headers[i].id.clone());
    }
    if over(&mut r, "line statistics") {
        return r;
    }

    // Secrets.
    let index = LineIndex::new(text);
    for i in rules.secret_set.matches(text).into_iter() {
        let rule = &rules.secrets[i];
        for caps in rule.regex.captures_iter(text) {
            let Some(m) = caps.get(rule.group) else { continue };
            let value = m.as_str();
            if rule
                .min_entropy
                .is_some_and(|min| entropy(value) < entropy_floor(value, min))
            {
                continue;
            }
            if rule.placeholder.as_ref().is_some_and(|p| p.is_match(value)) {
                continue;
            }
            let (line, col) = index.locate(m.start());
            r.secrets.push(SecretRange {
                start: m.start() as u32,
                end: m.end() as u32,
                line,
                col,
                rule: rule.id.clone(),
            });
            if r.secrets.len() > limits.max_secret_findings {
                r.complete = false;
                r.incomplete_reason = Some(format!(
                    "more than {} secret findings",
                    limits.max_secret_findings
                ));
                return r;
            }
        }
        if over(&mut r, "secret detection") {
            return r;
        }
    }
    r.secrets.sort();
    r.secrets.dedup();

    // Unicode. ASCII text has nothing to flag.
    if !text.is_ascii() {
        let flag = |r: &mut ScanResult, offset: usize, kind, c: char| {
            r.unicode_total += 1;
            if r.unicode.len() < limits.max_unicode_flags {
                let (line, col) = index.locate(offset);
                r.unicode.push(UnicodeFlag {
                    offset: offset as u32,
                    line,
                    col,
                    kind,
                    codepoint: c as u32,
                });
            }
        };
        let mut ident_start: Option<usize> = None;
        let mut ident_ascii = true;
        let check_ident = |r: &mut ScanResult, from: usize, to: usize, ascii: bool| {
            if !ascii && let Some((i, c)) = unicode::mixed_script(&text[from..to]) {
                flag(r, from + i, UnicodeKind::MixedScript, c);
            }
        };
        for (n, (i, c)) in text.char_indices().enumerate() {
            if n % (1 << 16) == 0 && n > 0 && over(&mut r, "unicode scan") {
                return r;
            }
            if let Some(kind) = unicode::hazard(c, i) {
                flag(&mut r, i, kind, c);
            }
            let is_ident = c.is_alphanumeric() || c == '_';
            match (is_ident, ident_start) {
                (true, None) => {
                    ident_start = Some(i);
                    ident_ascii = c.is_ascii();
                }
                (true, Some(_)) => ident_ascii &= c.is_ascii(),
                (false, Some(s)) => {
                    check_ident(&mut r, s, i, ident_ascii);
                    ident_start = None;
                }
                (false, None) => {}
            }
        }
        if let Some(s) = ident_start {
            check_ident(&mut r, s, text.len(), ident_ascii);
        }
        r.unicode.sort();
    }
    r.suspected_injection = suspected_prompt_injection(text);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings() {
        assert_eq!(decode(b"abc").0, Encoding::Utf8);
        assert_eq!(decode(b"\xEF\xBB\xBFabc").1.unwrap(), "abc");
        let le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("hé".encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        assert_eq!(
            decode(&le),
            (Encoding::Utf16Le, Some(Cow::Owned("hé".to_string())))
        );
        assert_eq!(decode(b"caf\xE9 cr\xE8me\n").0, Encoding::Latin1);
        assert_eq!(decode(b"PNG\x00\x01\x02").0, Encoding::Binary);
        assert_eq!(
            decode(&[0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07]).0,
            Encoding::Binary
        );
        assert_eq!(decode(b"\xFF\xFEa").0, Encoding::Binary, "odd UTF-16 length");
    }

    #[test]
    fn lines_and_minified() {
        let s = scan(b"a\nbb\nccc\n");
        assert_eq!((s.lines, s.max_line_len, s.avg_line_len), (3, 3, 2));
        assert!(!s.minified);
        let min = format!("var a={};{}", "x", "function(a,b){return a+b};".repeat(200));
        assert!(scan(min.as_bytes()).minified);
        let prose = "word ".repeat(1000);
        assert!(
            !scan(prose.as_bytes()).minified,
            "long lines with normal spacing are not minified"
        );
    }

    #[test]
    fn headers() {
        let s = scan(b"// Code generated by protoc-gen-go. DO NOT EDIT.\npackage x\n");
        assert_eq!(s.generated_header.as_deref(), Some("generated.header.go"));
        let late = format!("{}\n// Code generated by x. DO NOT EDIT.\n", "x".repeat(3000));
        assert!(
            scan(late.as_bytes()).generated_header.is_none(),
            "markers only count in the first 2 KiB"
        );
        assert!(
            scan(b"# Please do not edit this list by hand.\n")
                .generated_header
                .is_none()
        );
    }

    #[test]
    fn entropy_values() {
        assert_eq!(entropy(""), 0.0);
        assert_eq!(entropy("aaaa"), 0.0);
        assert!((entropy("abcd") - 2.0).abs() < 1e-9);
    }
}
