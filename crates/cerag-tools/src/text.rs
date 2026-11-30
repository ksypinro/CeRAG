//! Display-safe strings for everything that is not file content (SEC-013, TOOL-008).
//!
//! File content leaves the index only through `ContentView`. Other repository-derived strings (paths,
//! symbol names, signatures, commit messages, author names) go through [`visible`], which shows
//! hazardous Unicode and control characters as `⟦U+XXXX⟧` markers, so nothing invisible reaches a
//! model and a value cannot start a new line in the text rendering.

/// Whether a character is shown as a marker in metadata strings: the Unicode hazards flagged by
/// classification, C0 and C1 controls (newlines and tabs included: metadata fields are one line), and
/// the line and paragraph separators.
fn needs_marker(c: char, offset: usize) -> bool {
    c.is_control()
        || matches!(c as u32, 0x2028 | 0x2029)
        || cerag_classify::unicode::hazard(c, offset).is_some()
}

/// A one-line, display-safe copy of `s`.
pub fn visible(s: &str) -> String {
    if !s
        .char_indices()
        .any(|(i, c)| needs_marker(c, i) || c == '\u{FEFF}')
    {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len() + 8);
    for (i, c) in s.char_indices() {
        if needs_marker(c, i) || c == '\u{FEFF}' {
            out.push_str(&cerag_classify::unicode::visible(c));
        } else {
            out.push(c);
        }
    }
    out
}

/// Display-safe multi-line text that did not come through `ContentView` (commit messages): every line
/// goes through [`visible`], line breaks are kept.
pub fn visible_lines(s: &str) -> String {
    s.split('\n')
        .map(|l| visible(l.strip_suffix('\r').unwrap_or(l)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn ci_injection<'a>(values: impl IntoIterator<Item = &'a str>) -> bool {
    let mut suspected = false;
    for value in values {
        suspected |= cerag_classify::scan::suspected_prompt_injection(value);
    }
    suspected
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hazards_and_controls_become_markers() {
        assert_eq!(visible("src/a.rs"), "src/a.rs");
        assert_eq!(visible("a\u{202E}b"), "a⟦U+202E⟧b");
        assert_eq!(visible("a\nb"), "a⟦U+000A⟧b");
        assert_eq!(visible("x\u{1b}[31m"), "x⟦U+001B⟧[31m");
        assert_eq!(visible("\u{FEFF}x"), "⟦U+FEFF⟧x");
        assert_eq!(visible("tag\u{E0041}"), "tag⟦U+E0041⟧");
        assert_eq!(visible_lines("one\r\ntwo\u{200B}"), "one\ntwo⟦U+200B⟧");
    }
}
