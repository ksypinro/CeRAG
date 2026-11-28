//! File classes as a bitset, and the per-class policy (ING-010, ING-011).

use serde::{Deserialize, Serialize};

/// A set of classes and flags. Classes are not exclusive.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ClassSet(pub u32);

/// Not indexed at all; recorded so `cerag explain file` can say why.
pub const IGNORED: u32 = 1 << 0;
/// Produced by a tool.
pub const GENERATED: u32 = 1 << 1;
/// Third-party code copied into the repository.
pub const VENDORED: u32 = 1 << 2;
/// A dependency lockfile.
pub const LOCKFILE: u32 = 1 << 3;
/// Test code or test data.
pub const TEST: u32 = 1 << 4;
/// Configuration or build files.
pub const CONFIG: u32 = 1 << 5;
/// Documentation.
pub const DOCS: u32 = 1 << 6;
/// Not text.
pub const BINARY: u32 = 1 << 7;
/// Secret-bearing by name; content is never read.
pub const SENSITIVE: u32 = 1 << 8;
/// Minified (a kind of generated).
pub const MINIFIED: u32 = 1 << 9;
/// Above the source size cap: path and outline only (ING-014).
pub const OVERSIZE: u32 = 1 << 10;
/// Content was not fully scanned (too large or over the time budget). Fails closed: path only.
pub const UNSCANNED: u32 = 1 << 11;
/// Secret findings exist; their ranges are redacted on every output.
pub const HAS_SECRETS: u32 = 1 << 12;
/// Invisible, bidirectional or mixed-script characters were flagged.
pub const UNICODE_HAZARD: u32 = 1 << 13;
/// At least one line is longer than the display cap.
pub const LONG_LINES: u32 = 1 << 14;
/// Suspected prompt injection observed at ingestion. Advisory only.
pub const SUSPECTED_INJECTION: u32 = 1 << 15;
/// A Git LFS pointer, not the real content (ING-007).
pub const LFS_POINTER: u32 = 1 << 31;

/// Class names, in display order.
pub const NAMES: &[(u32, &str)] = &[
    (IGNORED, "ignored"),
    (SENSITIVE, "sensitive"),
    (BINARY, "binary"),
    (UNSCANNED, "unscanned"),
    (GENERATED, "generated"),
    (MINIFIED, "minified"),
    (VENDORED, "vendored"),
    (LOCKFILE, "lockfile"),
    (TEST, "test"),
    (CONFIG, "config"),
    (DOCS, "docs"),
    (OVERSIZE, "oversize"),
    (HAS_SECRETS, "has-secrets"),
    (UNICODE_HAZARD, "unicode-hazard"),
    (LONG_LINES, "long-lines"),
    (SUSPECTED_INJECTION, "suspected-injection"),
    (LFS_POINTER, "lfs-pointer"),
];

/// The bit for a class name.
pub fn bit(name: &str) -> Option<u32> {
    NAMES.iter().find(|(_, n)| *n == name).map(|(b, _)| *b)
}

/// The name of a single bit.
pub fn name(bit: u32) -> &'static str {
    NAMES
        .iter()
        .find(|(b, _)| *b == bit)
        .map(|(_, n)| *n)
        .unwrap_or("unknown")
}

impl ClassSet {
    /// Whether every bit in `bits` is set.
    pub fn has(self, bits: u32) -> bool {
        self.0 & bits == bits
    }

    /// Whether any bit in `bits` is set.
    pub fn any(self, bits: u32) -> bool {
        self.0 & bits != 0
    }

    /// Names of the set bits, in display order. `source` when no class bit is set.
    pub fn names(self) -> Vec<&'static str> {
        let v: Vec<&str> = NAMES
            .iter()
            .filter(|(b, _)| self.has(*b))
            .map(|(_, n)| *n)
            .collect();
        if self.0 & (IGNORED | SENSITIVE | BINARY | GENERATED | VENDORED | LOCKFILE | TEST | CONFIG | DOCS)
            == 0
        {
            std::iter::once("source").chain(v).collect()
        } else {
            v
        }
    }

    /// The policy for these classes (ING-011).
    pub fn policy(self) -> Policy {
        policy(self)
    }
}

/// What goes into the lexical index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lexical {
    /// Full content.
    Full,
    /// Path and outline only (oversize files).
    Outline,
    /// Parsed for dependencies only (lockfiles).
    DependenciesOnly,
    /// Path only.
    PathOnly,
    /// Nothing.
    None,
}

/// What goes into the symbol graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Graph {
    /// Definitions and references.
    Full,
    /// Definitions only.
    DefinitionsOnly,
    /// Keys as symbols where a schema is known.
    Keys,
    /// Headings as symbols.
    Headings,
    /// Nothing.
    None,
}

/// How results show the file by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Visibility {
    /// Shown.
    Shown,
    /// Shown with a label.
    Labelled,
    /// Collapsed behind its source, labelled.
    Collapsed,
    /// Hidden unless requested.
    Hidden,
    /// Path only.
    PathOnly,
    /// Absent.
    Absent,
}

/// The per-class policy (ING-011).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Lexical index.
    pub lexical: Lexical,
    /// Symbol graph.
    pub graph: Graph,
    /// Embedded.
    pub embed: bool,
    /// Default visibility in results.
    pub results: Visibility,
    /// Whether content may be read through [`crate::ContentView`] at all.
    pub content: bool,
}

fn policy(c: ClassSet) -> Policy {
    let p = |lexical, graph, embed, results, content| Policy {
        lexical,
        graph,
        embed,
        results,
        content,
    };
    if c.has(IGNORED) {
        return p(Lexical::None, Graph::None, false, Visibility::Absent, false);
    }
    if c.any(SENSITIVE | BINARY | UNSCANNED | LFS_POINTER) {
        return p(Lexical::PathOnly, Graph::None, false, Visibility::PathOnly, false);
    }
    if c.has(LOCKFILE) {
        return p(
            Lexical::DependenciesOnly,
            Graph::None,
            false,
            Visibility::Hidden,
            true,
        );
    }
    if c.has(VENDORED) {
        let lexical = if c.has(OVERSIZE) {
            Lexical::Outline
        } else {
            Lexical::Full
        };
        return p(lexical, Graph::DefinitionsOnly, false, Visibility::Hidden, true);
    }
    if c.any(GENERATED | MINIFIED) {
        let lexical = if c.has(OVERSIZE) {
            Lexical::Outline
        } else {
            Lexical::Full
        };
        return p(
            lexical,
            Graph::DefinitionsOnly,
            false,
            Visibility::Collapsed,
            true,
        );
    }
    if c.has(OVERSIZE) {
        return p(
            Lexical::Outline,
            Graph::DefinitionsOnly,
            false,
            Visibility::Shown,
            true,
        );
    }
    if c.has(DOCS) {
        return p(Lexical::Full, Graph::Headings, true, Visibility::Shown, true);
    }
    if c.has(CONFIG) {
        return p(Lexical::Full, Graph::Keys, true, Visibility::Shown, true);
    }
    if c.has(TEST) {
        return p(Lexical::Full, Graph::Full, true, Visibility::Labelled, true);
    }
    p(Lexical::Full, Graph::Full, true, Visibility::Shown, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_follows_the_requirement_table() {
        let pol = |b| ClassSet(b).policy();
        assert_eq!(pol(0).results, Visibility::Shown);
        assert!(pol(0).embed);
        assert_eq!(pol(TEST).results, Visibility::Labelled);
        assert_eq!(pol(GENERATED).graph, Graph::DefinitionsOnly);
        assert!(!pol(GENERATED).embed);
        assert_eq!(pol(GENERATED).results, Visibility::Collapsed);
        assert_eq!(pol(VENDORED).results, Visibility::Hidden);
        assert_eq!(pol(LOCKFILE).lexical, Lexical::DependenciesOnly);
        assert_eq!(pol(CONFIG).graph, Graph::Keys);
        assert_eq!(pol(DOCS).graph, Graph::Headings);
        assert_eq!(pol(BINARY).lexical, Lexical::PathOnly);
        assert!(!pol(SENSITIVE).content);
        assert!(!pol(UNSCANNED | TEST).content, "unscanned content fails closed");
        assert_eq!(pol(IGNORED | SENSITIVE).results, Visibility::Absent);
        assert_eq!(pol(OVERSIZE).lexical, Lexical::Outline);
        assert_eq!(ClassSet(TEST | HAS_SECRETS).names(), ["test", "has-secrets"]);
        assert_eq!(ClassSet(HAS_SECRETS).names(), ["source", "has-secrets"]);
    }
}
