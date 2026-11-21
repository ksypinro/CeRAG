//! Hash-anchored lines (TOOL-068, CHG-090).
//!
//! A line's anchor is its 1-based number and a short hash of its exact content: `41#7kq`. Reading
//! a file returns each line with its anchor; an edit names the anchors of the lines it touches and
//! is rejected outright if any of them no longer holds, so an edit never lands on a line that
//! changed (or moved) since it was read.
//!
//! The hash is three base-36 characters of BLAKE3 over the line's bytes, without the newline:
//! a changed line goes unnoticed with probability 1 in 46,656.

use std::fmt;

/// A line's short content hash (shared with `open`, [`cerag_core::anchor`]).
pub fn hash(line: &str) -> String {
    cerag_core::anchor::hash(line)
}

/// An anchor: a line number and the hash of the content it had.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Anchor {
    /// 1-based line number.
    pub line: usize,
    /// Content hash.
    pub hash: String,
}

impl fmt::Display for Anchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.line, self.hash)
    }
}

impl Anchor {
    /// Parses `41#7kq`.
    pub fn parse(s: &str) -> Option<Anchor> {
        let (l, h) = s.trim().split_once('#')?;
        let line: usize = l.parse().ok().filter(|n| *n > 0)?;
        cerag_core::anchor::valid(h).then(|| Anchor {
            line,
            hash: h.to_string(),
        })
    }

    /// Does the anchor still hold for these lines?
    pub fn holds(&self, lines: &[&str]) -> bool {
        lines.get(self.line - 1).is_some_and(|l| hash(l) == self.hash)
    }
}

/// The lines of a text, split on `\n` (a final newline does not make an extra line).
pub fn lines(text: &str) -> Vec<&str> {
    let t = text.strip_suffix('\n').unwrap_or(text);
    if t.is_empty() && text.is_empty() {
        return Vec::new();
    }
    t.split('\n').collect()
}

/// A text with an anchor before each line: `41#7kq|    return x`, for lines `start..=end`.
pub fn render(text: &str, start: usize, end: Option<usize>) -> String {
    let ls = lines(text);
    let end = end.unwrap_or(ls.len()).min(ls.len());
    let mut out = String::new();
    for (i, l) in ls.iter().enumerate().take(end).skip(start.saturating_sub(1)) {
        out.push_str(&format!("{}#{}|{l}\n", i + 1, hash(l)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anchors_identify_line_content() {
        let text = "a\n    b\nc\n";
        let r = render(text, 1, None);
        let first = r.lines().next().unwrap();
        let a = Anchor::parse(first.split('|').next().unwrap()).unwrap();
        assert_eq!(a.line, 1);
        assert!(a.holds(&lines(text)));
        assert!(
            !a.holds(&lines("x\n    b\nc\n")),
            "a changed line breaks its anchor"
        );
        assert_ne!(hash("    b"), hash("b"), "whitespace counts");
        assert!(
            Anchor::parse("0#abc").is_none()
                && Anchor::parse("3#ab").is_none()
                && Anchor::parse("3#ABC").is_none()
        );
        assert_eq!(render(text, 2, Some(2)).lines().count(), 1);
        assert_eq!(lines(""), Vec::<&str>::new());
        assert_eq!(lines("x"), ["x"]);
    }
}
