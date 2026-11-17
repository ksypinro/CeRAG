//! The fact segment: what parsing extracts from one blob (BP-08, ING-021 to ING-023).
//!
//! A fact segment holds the outline (symbols), identifier occurrences with roles, imports, scopes with
//! bindings for intra-file definition-use, comment and string ranges, parse status and the line table.
//! Every position is a byte offset into the original blob (ING-023): nothing is normalised.
//!
//! Segments are content-addressed by blob, language and extractor version, so a change to one
//! language's extractor invalidates only that language's segments (ING-026).

pub mod similarity;

use serde::{Deserialize, Serialize};

/// Bumped when the segment layout or the meaning of a field changes.
pub const FACTS_VERSION: u32 = 5;

/// A half-open byte range `[start, end)` into the blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize)]
pub struct Range {
    /// Start byte.
    pub start: u32,
    /// End byte (exclusive).
    pub end: u32,
}

impl Range {
    /// A range.
    pub fn new(start: usize, end: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    /// Whether `other` lies inside this range.
    pub fn contains(&self, other: &Range) -> bool {
        self.start <= other.start && other.end <= self.end
    }

    /// Length in bytes.
    pub fn len(&self) -> u32 {
        self.end - self.start
    }

    /// Whether the range is empty.
    pub fn is_empty(&self) -> bool {
        self.start == self.end
    }
}

/// Symbol kinds, compatible with SCIP and LSP (ING-022).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    /// Package.
    Package,
    /// Module.
    Module,
    /// Namespace.
    Namespace,
    /// Class.
    Class,
    /// Interface.
    Interface,
    /// Trait.
    Trait,
    /// Struct.
    Struct,
    /// Enum.
    Enum,
    /// Enum member.
    EnumMember,
    /// Function.
    Function,
    /// Method.
    Method,
    /// Constructor.
    Constructor,
    /// Field.
    Field,
    /// Property.
    Property,
    /// Variable.
    Variable,
    /// Constant.
    Constant,
    /// Parameter.
    Parameter,
    /// Type alias.
    TypeAlias,
    /// Type parameter.
    TypeParameter,
    /// Macro.
    Macro,
    /// Test.
    Test,
    /// Route.
    Route,
    /// Schema.
    Schema,
    /// Table.
    Table,
    /// Configuration key.
    ConfigKey,
}

impl SymbolKind {
    /// Every kind with its name, as used in query captures (`@definition.<name>`).
    pub const ALL: &'static [(SymbolKind, &'static str)] = &[
        (SymbolKind::Package, "package"),
        (SymbolKind::Module, "module"),
        (SymbolKind::Namespace, "namespace"),
        (SymbolKind::Class, "class"),
        (SymbolKind::Interface, "interface"),
        (SymbolKind::Trait, "trait"),
        (SymbolKind::Struct, "struct"),
        (SymbolKind::Enum, "enum"),
        (SymbolKind::EnumMember, "enum_member"),
        (SymbolKind::Function, "function"),
        (SymbolKind::Method, "method"),
        (SymbolKind::Constructor, "constructor"),
        (SymbolKind::Field, "field"),
        (SymbolKind::Property, "property"),
        (SymbolKind::Variable, "variable"),
        (SymbolKind::Constant, "constant"),
        (SymbolKind::Parameter, "parameter"),
        (SymbolKind::TypeAlias, "type_alias"),
        (SymbolKind::TypeParameter, "type_parameter"),
        (SymbolKind::Macro, "macro"),
        (SymbolKind::Test, "test"),
        (SymbolKind::Route, "route"),
        (SymbolKind::Schema, "schema"),
        (SymbolKind::Table, "table"),
        (SymbolKind::ConfigKey, "config_key"),
    ];

    /// The kind for a capture name.
    pub fn parse(name: &str) -> Option<SymbolKind> {
        Self::ALL.iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
    }

    /// The name.
    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(k, _)| *k == self)
            .map(|(_, n)| *n)
            .unwrap_or("unknown")
    }
}

/// Visibility, where the language expresses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Public or exported.
    Public,
    /// Protected.
    Protected,
    /// Internal, package or crate visibility.
    Internal,
    /// Private.
    Private,
}

/// One symbol in the outline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Symbol {
    /// Index in the outline.
    pub id: u32,
    /// Kind.
    pub kind: SymbolKind,
    /// Name.
    pub name: String,
    /// Names of the enclosing symbols and this one, joined by the language's separator.
    pub qualified_name: String,
    /// The declaration up to its body, whitespace collapsed, at most 240 characters.
    pub signature: String,
    /// Visibility, when the language expresses it.
    pub visibility: Option<Visibility>,
    /// Documentation comment or docstring, markers stripped.
    pub doc: Option<String>,
    /// Range of the name.
    pub name_range: Range,
    /// Range of the whole definition.
    pub body_range: Range,
    /// Enclosing symbol.
    pub parent: Option<u32>,
    /// Embedded region the symbol came from, if not the host language.
    pub region: Option<u32>,
}

/// What an occurrence does, when syntax can tell (ING-021).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// Defines the name.
    Def,
    /// Refers to a type or a class.
    Ref,
    /// Calls it.
    Call,
    /// Imports it.
    Import,
    /// Implements or extends it.
    Impl,
}

/// One identifier occurrence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrence {
    /// Range of the identifier.
    pub range: Range,
    /// The identifier.
    pub name: String,
    /// Role, when syntactically determinable.
    pub role: Option<Role>,
    /// Innermost enclosing symbol.
    pub enclosing: Option<u32>,
    /// The binding it resolves to inside this file: (scope, binding index).
    pub binding: Option<(u32, u32)>,
    /// For a name in member position (`a.b`, `recv.m()`, `Foo::bar`), the text it is accessed on;
    /// empty when that is not a simple expression. `None` for other names (version 2).
    pub qualifier: Option<String>,
}

/// An import or export statement.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Import {
    /// Range of the statement.
    pub range: Range,
    /// Syntax node kind of the statement, for example `import_from_statement`.
    pub kind: String,
    /// The module or path as written, quotes removed.
    pub specifier: String,
    /// Names imported.
    pub names: Vec<String>,
    /// Alias, if any.
    pub alias: Option<String>,
    /// Wildcard import (`*`, `.*`, `::*`).
    pub wildcard: bool,
    /// A re-export.
    pub reexport: bool,
}

/// A name bound in a scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    /// The name.
    pub name: String,
    /// Where it is bound.
    pub name_range: Range,
    /// The outline symbol, when the binding is one.
    pub symbol: Option<u32>,
}

/// A lexical scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Range.
    pub range: Range,
    /// Enclosing scope; the file scope (index 0) has none.
    pub parent: Option<u32>,
    /// Names bound directly in this scope.
    pub bindings: Vec<Binding>,
}

/// How the file parsed (ING-020).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseStatus {
    /// Error and missing nodes.
    pub error_count: u32,
    /// Their ranges, at most 100.
    pub error_ranges: Vec<Range>,
    /// The parse stopped early (time budget or cancellation); facts cover what was parsed.
    pub incomplete: Option<String>,
    /// The tree was deeper than the depth limit; nodes below it were not visited.
    pub depth_truncated: bool,
}

/// How facts were extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Precision {
    /// A syntax tree from a grammar.
    Syntax,
    /// Line patterns (ING-024): definitions only, at reduced precision.
    Pattern,
}

/// A region in another language inside the host file (ING-025).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// Language of the region.
    pub language: String,
    /// Where it is (for notebook cells: the span of the cell's source in the JSON).
    pub range: Range,
    /// What it is: `markdown-fence`, `html-script`, `notebook-cell`, and so on.
    pub kind: String,
}

/// Everything extracted from one blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FactSegment {
    /// [`FACTS_VERSION`].
    pub version: u32,
    /// Host language.
    pub language: String,
    /// Language tier (ING-009).
    pub tier: u8,
    /// Extractor identity: language, grammar version and query-pack hash.
    pub extractor: String,
    /// How facts were extracted.
    pub precision: Precision,
    /// Symbols, in source order.
    pub outline: Vec<Symbol>,
    /// Identifier occurrences, in source order. Empty for oversize, generated and vendored files.
    pub occurrences: Vec<Occurrence>,
    /// Imports and exports.
    pub imports: Vec<Import>,
    /// Scopes; index 0 is the file.
    pub scopes: Vec<Scope>,
    /// Comment ranges.
    pub comments: Vec<Range>,
    /// String literal ranges.
    pub strings: Vec<Range>,
    /// Embedded regions.
    pub regions: Vec<Region>,
    /// Parse status.
    pub parse_status: ParseStatus,
    /// Byte offset of each line start (ING-023).
    pub line_table: Vec<u32>,
    /// The `SPDX-License-Identifier` expression in the file's first 4 KiB (CON-040).
    pub licence: Option<String>,
    /// Documentation sections by heading (Markdown only), in source order (ING-033).
    pub sections: Vec<Section>,
    /// Documentation links and code spans (Markdown only), in source order (ING-033).
    pub links: Vec<DocLink>,
    /// String literals that name configuration keys, in source order (ING-032).
    pub keys: Vec<KeyRef>,
    /// Near-duplicate fingerprints of the file and its larger definitions (ING-052).
    pub fingerprints: Vec<similarity::Fingerprint>,
    /// Chunk boundaries from the syntax tree (RET-030, BP-28), tiling the file in source order. Empty
    /// for files without a grammar: they are chunked from their text.
    pub chunks: Vec<ChunkSpan>,
}

/// How a chunk was cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChunkKind {
    /// Syntax nodes, split at child boundaries and merged.
    Syntax,
    /// A documentation section under a heading.
    Heading,
    /// Blank-line separated blocks.
    Block,
    /// A sliding window with overlap: the last resort.
    Window,
}

/// One chunk's byte range in the blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkSpan {
    /// First byte.
    pub start: u32,
    /// End (exclusive).
    pub end: u32,
    /// How it was cut.
    pub kind: ChunkKind,
}

/// A documentation section: a heading and the text under it, up to the next heading of the same or a
/// higher level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Section {
    /// Heading text.
    pub title: String,
    /// Heading level, 1 to 6.
    pub level: u8,
    /// Where the heading text is.
    pub title_range: Range,
    /// The heading line through the end of the section.
    pub range: Range,
    /// The enclosing section.
    pub parent: Option<u32>,
}

/// A link or a code span in documentation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocLink {
    /// Where it is.
    pub range: Range,
    /// The link target, or the code span's text.
    pub target: String,
    /// A code span (`` `name` ``) rather than a link.
    pub code: bool,
}

/// A string literal whose text names a configuration key: an environment-variable name
/// (`DATABASE_URL`) or a dotted setting (`spring.datasource.url`), bare or inside `${…}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyRef {
    /// The literal.
    pub range: Range,
    /// The key.
    pub name: String,
}

/// The configuration key a string literal's text names, if it looks like one.
pub fn key_like(text: &str) -> Option<String> {
    let t = text.trim();
    let t = t
        .strip_prefix("${")
        .and_then(|r| r.strip_suffix('}'))
        .map(|r| r.split(':').next().unwrap_or(r))
        .unwrap_or(t);
    if t.len() < 3 || t.len() > 100 {
        return None;
    }
    let env = t.chars().next().is_some_and(|c| c.is_ascii_uppercase())
        && t.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    let dotted = t.contains('.')
        && !t.starts_with('.')
        && !t.ends_with('.')
        && !t.contains("..")
        && t.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && t.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'));
    (env || dotted).then(|| t.to_string())
}

/// The expression of an `SPDX-License-Identifier` line in the first 4 KiB of a blob.
pub fn spdx_header(bytes: &[u8]) -> Option<String> {
    let head = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(head);
    let i = text.find("SPDX-License-Identifier:")?;
    let rest = &text[i + "SPDX-License-Identifier:".len()..];
    let line = rest.lines().next().unwrap_or("");
    let expr = line
        .trim()
        .trim_end_matches("*/")
        .trim_end_matches("-->")
        .trim_end_matches("#}")
        .trim_end_matches("--%>")
        .trim();
    let ok = !expr.is_empty()
        && expr.len() <= 200
        && expr
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " .-+():".contains(c));
    ok.then(|| expr.split_whitespace().collect::<Vec<_>>().join(" "))
}

impl FactSegment {
    /// 1-based line of a byte offset.
    pub fn line_of(&self, offset: u32) -> u32 {
        self.line_table.partition_point(|&s| s <= offset) as u32
    }

    /// Symbols whose parent is `parent` (`None`: top level).
    pub fn children(&self, parent: Option<u32>) -> impl Iterator<Item = &Symbol> {
        self.outline.iter().filter(move |s| s.parent == parent)
    }
}

/// Byte offsets of line starts in `bytes`, counting `\n` only (CRLF lines start after the `\n`).
pub fn line_table(bytes: &[u8]) -> Vec<u32> {
    let mut t = vec![0u32];
    t.extend(
        bytes
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i as u32 + 1),
    );
    if t.last() == Some(&(bytes.len() as u32)) && !bytes.is_empty() {
        t.pop(); // no line starts at the very end
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_tables_and_lookup() {
        assert_eq!(line_table(b""), [0]);
        assert_eq!(line_table(b"a\nbb\n"), [0, 2]);
        assert_eq!(line_table(b"a\r\nb"), [0, 3]);
        let seg = FactSegment {
            version: FACTS_VERSION,
            language: "x".into(),
            tier: 1,
            extractor: String::new(),
            precision: Precision::Syntax,
            outline: vec![],
            occurrences: vec![],
            imports: vec![],
            scopes: vec![],
            comments: vec![],
            strings: vec![],
            regions: vec![],
            parse_status: ParseStatus::default(),
            line_table: line_table(b"a\nbb\nccc"),
            licence: None,
            sections: Vec::new(),
            links: Vec::new(),
            keys: Vec::new(),
            fingerprints: Vec::new(),
            chunks: Vec::new(),
        };
        assert_eq!(
            (seg.line_of(0), seg.line_of(2), seg.line_of(3), seg.line_of(5)),
            (1, 2, 2, 3)
        );
    }

    #[test]
    fn kinds_round_trip() {
        for (k, n) in SymbolKind::ALL {
            assert_eq!(SymbolKind::parse(n), Some(*k));
            assert_eq!(k.name(), *n);
        }
        assert_eq!(SymbolKind::ALL.len(), 25, "ING-022 vocabulary");
    }
}
