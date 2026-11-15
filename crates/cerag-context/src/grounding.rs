//! The grounding policy and the quote check (CTX-062, CTX-063, BP-20).
//!
//! An answer is split into blocks: paragraphs, list items (findings), table rows, headings and fenced
//! code. A block makes a repository claim when it names code: a citation, an inline code span, a
//! file path, or an identifier written the way code writes them (`snake_case`, `CamelCase`,
//! `name(`, `a::b`, `a.b(`). Headings make no claim; fenced code is a quote, credited to the block
//! before it.
//!
//! For T2 to T5 an answer is grounded when it has at least one citation, every citation validates, and
//! every claim block carries a citation (in the block or in the code it quotes). Failures are listed,
//! never repaired. Other task classes get the same checks reported, without a verdict.
//!
//! The quote check compares code quoted in the answer (fenced blocks, and long inline spans) with the
//! range its citation names, after normalising whitespace. Line-number gutters, elision markers,
//! `…` and CERAG's `⟦…⟧` markers split a quote into segments; each segment must occur in the range,
//! in order.

use crate::TaskClass;
use serde::{Deserialize, Serialize};

/// Kinds of answer blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    /// A paragraph.
    Paragraph,
    /// A list item: one finding.
    Item,
    /// A table row.
    Row,
    /// A heading.
    Heading,
    /// Fenced code.
    Code,
}

/// One block of an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Block {
    /// Kind.
    pub kind: BlockKind,
    /// Byte range in the answer.
    pub start: usize,
    /// End, exclusive.
    pub end: usize,
    /// First line in the answer, 1-based.
    pub line: u32,
    /// The block makes a repository claim.
    pub claim: bool,
    /// For code: the fence's language.
    pub lang: Option<String>,
}

fn fence(line: &str) -> Option<(char, usize, String)> {
    let t = line.trim_start();
    let c = t.chars().next()?;
    if c != '`' && c != '~' {
        return None;
    }
    let n = t.chars().take_while(|&x| x == c).count();
    (n >= 3).then(|| (c, n, t[n..].trim().to_string()))
}

fn is_item(line: &str) -> bool {
    let t = line.trim_start();
    if t.starts_with("- ") || t.starts_with("* ") || t.starts_with("+ ") {
        return true;
    }
    let digits = t.chars().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && (t[digits..].starts_with(". ") || t[digits..].starts_with(") "))
}

/// Splits an answer into blocks.
pub fn blocks(text: &str) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::new();
    let mut cur: Option<Block> = None;
    let mut code: Option<(char, usize)> = None;
    let mut offset = 0usize;
    let mut table_header = false;
    let close = |cur: &mut Option<Block>, out: &mut Vec<Block>| {
        if let Some(b) = cur.take() {
            out.push(b);
        }
    };
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let line_no = i as u32 + 1;
        let (s, e) = (offset, offset + raw.len());
        offset = e;
        let line = raw.trim_end_matches(['\n', '\r']);
        if let Some((c, n)) = code {
            if let Some(b) = cur.as_mut() {
                b.end = e;
            }
            if fence(line).is_some_and(|(fc, fn_, rest)| fc == c && fn_ >= n && rest.is_empty()) {
                code = None;
                close(&mut cur, &mut out);
            }
            continue;
        }
        if let Some((c, n, lang)) = fence(line) {
            close(&mut cur, &mut out);
            code = Some((c, n));
            cur = Some(Block {
                kind: BlockKind::Code,
                start: s,
                end: e,
                line: line_no,
                claim: false,
                lang: (!lang.is_empty()).then_some(lang.split_whitespace().next().unwrap_or("").to_string()),
            });
            continue;
        }
        if line.trim().is_empty() {
            close(&mut cur, &mut out);
            table_header = false;
            continue;
        }
        let t = line.trim_start();
        let new = |kind| Block {
            kind,
            start: s,
            end: e,
            line: line_no,
            claim: false,
            lang: None,
        };
        if t.starts_with('#') && t.trim_start_matches('#').starts_with(' ') {
            close(&mut cur, &mut out);
            out.push(new(BlockKind::Heading));
            continue;
        }
        if t.starts_with('|') {
            close(&mut cur, &mut out);
            let separator = t.chars().all(|c| "|-: ".contains(c));
            if separator {
                // The row before was the header: it names columns, not claims.
                if let Some(h) = out.last_mut().filter(|b| b.kind == BlockKind::Row) {
                    h.kind = BlockKind::Heading;
                }
                table_header = true;
                continue;
            }
            let _ = table_header;
            out.push(new(BlockKind::Row));
            continue;
        }
        if is_item(line) {
            close(&mut cur, &mut out);
            cur = Some(new(BlockKind::Item));
            continue;
        }
        match cur.as_mut() {
            Some(b) if b.kind != BlockKind::Code => b.end = e,
            _ => {
                close(&mut cur, &mut out);
                cur = Some(new(BlockKind::Paragraph));
            }
        }
    }
    close(&mut cur, &mut out);
    for b in &mut out {
        b.claim = match b.kind {
            BlockKind::Paragraph | BlockKind::Item | BlockKind::Row => is_claim(&text[b.start..b.end]),
            _ => false,
        };
    }
    out
}

/// Whether text names code.
pub fn is_claim(text: &str) -> bool {
    if !crate::cite::extract(text).is_empty() {
        return true;
    }
    // Inline code spans.
    if text.matches('`').count() >= 2 {
        return true;
    }
    for word in text.split(|c: char| c.is_whitespace() || "()[]{},;\"'".contains(c)) {
        let w = word.trim_matches(|c: char| ".:!?".contains(c));
        if w.len() < 3 {
            continue;
        }
        let alpha = w.chars().any(|c| c.is_ascii_alphabetic());
        // A file path.
        if w.contains('/') && w.rsplit('/').next().is_some_and(|n| n.contains('.')) && alpha {
            return true;
        }
        // snake_case, a::b, CamelCase inside a word.
        if alpha && (w.contains('_') && !w.starts_with('_') || w.contains("::")) {
            return true;
        }
        let chars: Vec<char> = w.chars().collect();
        if chars
            .windows(2)
            .any(|p| p[0].is_ascii_lowercase() && p[1].is_ascii_uppercase())
            && chars.iter().all(|c| c.is_ascii_alphanumeric())
        {
            return true;
        }
    }
    // A call: `name(` or `a.b(`.
    let b = text.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'(' && i > 0 && (b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_') {
            let start = b[..i]
                .iter()
                .rposition(|x| !(x.is_ascii_alphanumeric() || *x == b'_' || *x == b'.'))
                .map_or(0, |p| p + 1);
            let name = &text[start..i];
            if name.contains('.') || name.contains('_') || name.chars().any(|c| c.is_ascii_uppercase()) {
                return true;
            }
        }
    }
    false
}

/// The grounding verdict and what failed (CTX-062).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    /// `Some(true)` grounded, `Some(false)` not grounded, `None` for task classes the policy does not
    /// cover (T1, T6).
    pub grounded: Option<bool>,
    /// Citations found.
    pub citations: usize,
    /// Citations that did not validate.
    pub invalid: usize,
    /// Blocks that make a repository claim.
    pub claims: usize,
    /// Claim blocks without a citation, by index into the blocks.
    pub uncited: Vec<usize>,
    /// Why the answer is not grounded, CERAG's text.
    pub reasons: Vec<String>,
}

/// Applies the policy. `valid` gives, for each citation's offset in the answer, whether it validated.
pub fn assess(class: TaskClass, text: &str, blocks: &[Block], valid: &[(usize, bool)]) -> Assessment {
    let _ = text;
    // Each citation counts for its block; citations in fenced code count for the block before it.
    let owner = |off: usize| -> Option<usize> {
        let i = blocks.iter().position(|b| b.start <= off && off < b.end)?;
        if blocks[i].kind == BlockKind::Code {
            (0..i)
                .rev()
                .find(|&j| blocks[j].kind != BlockKind::Code && blocks[j].kind != BlockKind::Heading)
        } else {
            Some(i)
        }
    };
    let mut cited = vec![false; blocks.len()];
    for &(off, _) in valid {
        if let Some(i) = owner(off) {
            cited[i] = true;
        }
    }
    let uncited: Vec<usize> = (0..blocks.len())
        .filter(|&i| blocks[i].claim && !cited[i])
        .collect();
    let invalid = valid.iter().filter(|v| !v.1).count();
    let claims = blocks.iter().filter(|b| b.claim).count();
    let mut reasons = Vec::new();
    if valid.is_empty() {
        reasons.push("the answer has no citations".into());
    }
    if invalid > 0 {
        reasons.push(format!("{invalid} of {} citations do not validate", valid.len()));
    }
    if !uncited.is_empty() {
        reasons.push(format!(
            "{} of {claims} blocks that make repository claims have no citation",
            uncited.len()
        ));
    }
    let covered = matches!(
        class,
        TaskClass::T2 | TaskClass::T3 | TaskClass::T4 | TaskClass::T5
    );
    Assessment {
        grounded: covered.then_some(reasons.is_empty()),
        citations: valid.len(),
        invalid,
        claims,
        uncited,
        reasons,
    }
}

/// A quote in an answer and the citation it is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Quote {
    /// Byte range of the quoted code in the answer.
    pub start: usize,
    /// End, exclusive.
    pub end: usize,
    /// Offset of the citation it is attributed to, when there is one.
    pub citation: Option<usize>,
}

/// Inline spans shorter than this are names, not quotes.
const MIN_INLINE_QUOTE: usize = 20;

/// Quotes in an answer: fenced code (not JSON) and long inline spans, each attributed to the nearest
/// citation before it in its block, or, for fenced code, the last citation of the block before it or
/// the first one inside it.
pub fn quotes(text: &str, blocks: &[Block], citations: &[usize]) -> Vec<Quote> {
    let mut out = Vec::new();
    for (i, b) in blocks.iter().enumerate() {
        match b.kind {
            BlockKind::Code => {
                if b.lang.as_deref().is_some_and(|l| l.eq_ignore_ascii_case("json")) {
                    continue;
                }
                // The content, without the fence lines.
                let body = &text[b.start..b.end];
                let first_nl = body.find('\n').map_or(body.len(), |p| p + 1);
                let last = body
                    .trim_end_matches(['\n', '\r'])
                    .rfind('\n')
                    .map_or(first_nl, |p| p + 1);
                let (s, e) = (b.start + first_nl, b.start + last.max(first_nl));
                let before = (0..i)
                    .rev()
                    .find(|&j| blocks[j].kind != BlockKind::Code)
                    .and_then(|j| {
                        citations
                            .iter()
                            .rev()
                            .find(|&&c| c >= blocks[j].start && c < blocks[j].end)
                            .copied()
                    });
                let inside = citations.iter().find(|&&c| c >= b.start && c < b.end).copied();
                out.push(Quote {
                    start: s,
                    end: e,
                    citation: before.or(inside),
                });
            }
            BlockKind::Paragraph | BlockKind::Item | BlockKind::Row => {
                let seg = &text[b.start..b.end];
                let mut pos = 0;
                while let Some(a) = seg[pos..].find('`') {
                    let a = pos + a;
                    let Some(len) = seg[a + 1..].find('`') else { break };
                    let (s, e) = (a + 1, a + 1 + len);
                    pos = e + 1;
                    let inner = &seg[s..e];
                    let codeish = inner.contains(' ') || inner.chars().any(|c| "(=;{.".contains(c));
                    if inner.len() < MIN_INLINE_QUOTE || !codeish || crate::cite::parse(inner).is_ok() {
                        continue;
                    }
                    let abs = b.start + s;
                    let attributed = citations
                        .iter()
                        .rev()
                        .find(|&&c| c >= b.start && c < abs)
                        .or_else(|| citations.iter().find(|&&c| c > abs && c < b.end))
                        .copied();
                    out.push(Quote {
                        start: abs,
                        end: b.start + e,
                        citation: attributed,
                    });
                }
            }
            BlockKind::Heading => {}
        }
    }
    out
}

/// The outcome of a quote check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuoteCheck {
    /// Every segment occurs in the cited range, in order.
    Matches,
    /// A segment does not occur in the cited range.
    Mismatch,
    /// Nothing to compare: no citation, or the citation did not validate.
    Unchecked,
}

fn collapse(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Strips a line-number gutter (`41  code`, `41 | code`, `>  41 | code`) from every line, when every
/// non-empty line has one.
fn strip_gutters(lines: Vec<&str>) -> Vec<String> {
    let gutter = |l: &str| -> Option<usize> {
        let t = l.trim_start_matches(['>', ' ']);
        let lead = l.len() - t.len();
        let d = t.chars().take_while(|c| c.is_ascii_digit()).count();
        if d == 0 {
            return None;
        }
        let rest = &t[d..];
        let sep = if let Some(r) = rest.strip_prefix(" | ") {
            rest.len() - r.len()
        } else if rest.starts_with("  ") || rest.is_empty() {
            rest.len() - rest.trim_start_matches(' ').len()
        } else {
            return None;
        };
        Some(lead + d + sep.min(rest.len()))
    };
    let all = lines.iter().filter(|l| !l.trim().is_empty()).all(|l| {
        gutter(l).is_some() || l.trim_start().starts_with('⋯') || l.trim_start().starts_with("doc:")
    });
    let any = lines.iter().any(|l| gutter(l).is_some());
    lines
        .into_iter()
        .map(|l| match (all && any, gutter(l)) {
            (true, Some(n)) => l[n..].to_string(),
            _ => l.to_string(),
        })
        .collect()
}

/// Segments of a quote: runs of lines between markers, whitespace collapsed; CERAG's `⟦…⟧` markers and
/// `…` split a line.
fn segments(quote: &str) -> Vec<String> {
    let lines = strip_gutters(quote.lines().collect());
    let mut out = Vec::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut Vec<String>| {
        let c = collapse(cur);
        if c.chars().count() >= 3 {
            out.push(c);
        }
        cur.clear();
    };
    for l in lines {
        let t = l.trim();
        if t.starts_with('⋯')
            || t.starts_with("doc:")
            || t == "..."
            || t == "…"
            || t.starts_with("// ...")
            || t.starts_with("# ...")
        {
            flush(&mut cur, &mut out);
            continue;
        }
        // Split at markers inside the line.
        let mut rest = l.as_str();
        loop {
            let m = [rest.find('⟦'), rest.find('…')].into_iter().flatten().min();
            match m {
                Some(p) => {
                    cur.push_str(&rest[..p]);
                    flush(&mut cur, &mut out);
                    let after = &rest[p..];
                    rest = if after.starts_with('⟦') {
                        after.find('⟧').map_or("", |q| &after[q + '⟧'.len_utf8()..])
                    } else {
                        &after['…'.len_utf8()..]
                    };
                }
                None => {
                    cur.push_str(rest);
                    cur.push('\n');
                    break;
                }
            }
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Whether `quote` occurs in `source` (the cited range), whitespace aside (CTX-063).
pub fn check_quote(quote: &str, source: &str) -> QuoteCheck {
    let src = collapse(source);
    let segs = segments(quote);
    if segs.is_empty() {
        return QuoteCheck::Unchecked;
    }
    let mut pos = 0;
    for s in segs {
        match src[pos..].find(&s) {
            Some(p) => pos += p + s.len(),
            None => return QuoteCheck::Mismatch,
        }
    }
    QuoteCheck::Matches
}

#[cfg(test)]
mod tests {
    use super::*;

    const ANSWER: &str = "# Retries\n\
\n\
Requests are retried by `retry_with_backoff` (src/net.rs:10-30@abcdef0).\n\
\n\
```rust\n\
fn retry_with_backoff(n: u32) {\n\
    sleep(n);\n\
}\n\
```\n\
\n\
- The delay doubles each time, see src/net.rs:15@abcdef0.\n\
- `RetryPolicy` caps it at ten attempts.\n\
\n\
| Setting | Default |\n\
|---|---|\n\
| `max_attempts` | 10 |\n\
\n\
Thanks for asking; I hope this helps.\n";

    #[test]
    fn answers_split_into_blocks_and_claims() {
        let b = blocks(ANSWER);
        let kinds: Vec<(BlockKind, bool)> = b.iter().map(|x| (x.kind, x.claim)).collect();
        assert_eq!(
            kinds,
            [
                (BlockKind::Heading, false),
                (BlockKind::Paragraph, true),
                (BlockKind::Code, false),
                (BlockKind::Item, true),
                (BlockKind::Item, true),
                (BlockKind::Heading, false),
                (BlockKind::Row, true),
                (BlockKind::Paragraph, false),
            ]
        );
        assert_eq!(b[2].lang.as_deref(), Some("rust"));
        assert_eq!(b[3].line, 11);
    }

    #[test]
    fn the_policy_needs_valid_citations_on_every_claim() {
        let b = blocks(ANSWER);
        let cites: Vec<(usize, bool)> = crate::cite::extract(ANSWER)
            .iter()
            .map(|c| (c.offset, true))
            .collect();
        let a = assess(TaskClass::T2, ANSWER, &b, &cites);
        assert_eq!(a.grounded, Some(false));
        assert_eq!((a.claims, a.uncited.clone()), (4, vec![4, 6]));
        assert!(a.reasons[0].contains("2 of 4 blocks"), "{:?}", a.reasons);
        // Cited claims and valid citations: grounded.
        let good = "The loop is `retry` (src/net.rs:1-3@abcdef0).\n\n- It sleeps, src/net.rs:2@abcdef0.\n";
        let cites: Vec<(usize, bool)> = crate::cite::extract(good)
            .iter()
            .map(|c| (c.offset, true))
            .collect();
        assert_eq!(
            assess(TaskClass::T3, good, &blocks(good), &cites).grounded,
            Some(true)
        );
        // One invalid citation is enough to fail.
        let mut bad = cites.clone();
        bad[1].1 = false;
        let a = assess(TaskClass::T3, good, &blocks(good), &bad);
        assert_eq!(a.grounded, Some(false));
        assert!(a.reasons[0].contains("1 of 2 citations"));
        // No citations at all.
        assert_eq!(
            assess(TaskClass::T4, "Plain words.", &blocks("Plain words."), &[]).grounded,
            Some(false)
        );
        // T1 and T6 get no verdict.
        assert_eq!(assess(TaskClass::T1, good, &blocks(good), &cites).grounded, None);
    }

    #[test]
    fn citations_in_quoted_code_count_for_the_block_before() {
        let t = "The handler calls `route`:\n\n```python\n# app.py:4-6@abcdef0\ndef handle(): route()\n```\n";
        let b = blocks(t);
        let cites: Vec<(usize, bool)> = crate::cite::extract(t).iter().map(|c| (c.offset, true)).collect();
        assert_eq!(cites.len(), 1);
        assert_eq!(assess(TaskClass::T2, t, &b, &cites).grounded, Some(true));
    }

    #[test]
    fn quotes_are_attributed_and_checked() {
        let b = blocks(ANSWER);
        let cites: Vec<usize> = crate::cite::extract(ANSWER).iter().map(|c| c.offset).collect();
        let q = quotes(ANSWER, &b, &cites);
        assert_eq!(q.len(), 1, "{q:?}");
        assert_eq!(q[0].citation, Some(cites[0]));
        let quote = &ANSWER[q[0].start..q[0].end];
        assert_eq!(quote, "fn retry_with_backoff(n: u32) {\nsleep(n);\n}\n");
        let source = "// header\nfn   retry_with_backoff(n: u32)  {\n\tsleep(n);\n}\nfn other() {}\n";
        assert_eq!(check_quote(quote, source), QuoteCheck::Matches);
        assert_eq!(
            check_quote("fn retry_with_backoff(n: u64) {", source),
            QuoteCheck::Mismatch
        );
        // Gutters, elision markers and redaction markers are not part of the code.
        let gutter = " 2  fn retry_with_backoff(n: u32) {\n    ⋯ 1 lines elided: a.rs:3@abcdef0\n 4  }\n";
        assert_eq!(check_quote(gutter, source), QuoteCheck::Matches);
        let piped = "   2 | fn retry_with_backoff(n: u32) {\n   3 |     sleep(n);\n";
        assert_eq!(check_quote(piped, source), QuoteCheck::Matches);
        let redacted = "key = \"⟦redacted:aws-key⟧\"\nnext()";
        assert_eq!(
            check_quote(redacted, "key = \"AKIA123\"\nnext()"),
            QuoteCheck::Matches
        );
        // Out of order is a mismatch.
        assert_eq!(
            check_quote("sleep(n);\n...\nfn retry_with_backoff(n: u32)", source),
            QuoteCheck::Mismatch
        );
        assert_eq!(check_quote("  \n", source), QuoteCheck::Unchecked);
    }

    #[test]
    fn long_inline_spans_are_quotes_and_names_are_not() {
        let t = "It returns `self.rows[key - 1]` from src/store.py:16-17@abcdef0, via `load`.\n";
        let b = blocks(t);
        let cites: Vec<usize> = crate::cite::extract(t).iter().map(|c| c.offset).collect();
        let q = quotes(t, &b, &cites);
        assert_eq!(q.len(), 0, "short spans are names: {q:?}");
        let t = "It returns `return self.rows[key - 1]` (src/store.py:16-17@abcdef0).\n";
        let cites: Vec<usize> = crate::cite::extract(t).iter().map(|c| c.offset).collect();
        let q = quotes(t, &blocks(t), &cites);
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].citation, Some(cites[0]));
        assert_eq!(&t[q[0].start..q[0].end], "return self.rows[key - 1]");
    }
}
