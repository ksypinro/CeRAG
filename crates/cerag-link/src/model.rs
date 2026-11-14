//! Graph vocabulary: tiers, edge kinds, symbol keys (GRA-002 to GRA-004, GRA-010).

use cerag_facts::{Range, SymbolKind};
use serde::{Deserialize, Serialize};

/// The version of the link step's output. It is part of every memo key and of the extractor recorded on
/// each edge (GRA-003).
pub const LINK_VERSION: u32 = 1;

/// The extractor recorded on edges.
pub fn extractor() -> String {
    format!("cerag-link/{LINK_VERSION}+facts/{}", cerag_facts::FACTS_VERSION)
}

/// Precision tier (GRA-010). Ordered from weakest to strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// Derived from history, conventions, string matching or a model.
    Inferred,
    /// A name-based match with several plausible targets, or dynamic dispatch with a candidate set.
    Candidate,
    /// Resolved by import-aware, scope-aware syntactic analysis.
    Resolved,
    /// Resolved by a compiler, type checker or precise indexer.
    Exact,
}

impl Tier {
    /// Lower-case name.
    pub fn name(self) -> &'static str {
        match self {
            Tier::Inferred => "inferred",
            Tier::Candidate => "candidate",
            Tier::Resolved => "resolved",
            Tier::Exact => "exact",
        }
    }

    /// Parses a name.
    pub fn parse(s: &str) -> Option<Tier> {
        [Tier::Inferred, Tier::Candidate, Tier::Resolved, Tier::Exact]
            .into_iter()
            .find(|t| t.name() == s)
    }
}

/// Edge types produced by the syntactic link step (a subset of GRA-002; later phases add the rest).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum EdgeKind {
    /// Parent symbol to child symbol.
    Contains,
    /// File to a symbol it defines at top level.
    Defines,
    /// File to file (module import), or file to an imported symbol.
    Imports,
    /// A use of a symbol that is not a call.
    References,
    /// A call.
    Calls,
    /// A call that constructs a type.
    Instantiates,
    /// Subtype to supertype (class to class, interface to interface).
    Extends,
    /// Type to interface or trait.
    Implements,
    /// Method to the supertype method it overrides.
    Overrides,
}

impl EdgeKind {
    /// Every kind, in order.
    pub const ALL: [EdgeKind; 9] = [
        EdgeKind::Contains,
        EdgeKind::Defines,
        EdgeKind::Imports,
        EdgeKind::References,
        EdgeKind::Calls,
        EdgeKind::Instantiates,
        EdgeKind::Extends,
        EdgeKind::Implements,
        EdgeKind::Overrides,
    ];

    /// Upper-case name as in GRA-002.
    pub fn name(self) -> &'static str {
        match self {
            EdgeKind::Contains => "CONTAINS",
            EdgeKind::Defines => "DEFINES",
            EdgeKind::Imports => "IMPORTS",
            EdgeKind::References => "REFERENCES",
            EdgeKind::Calls => "CALLS",
            EdgeKind::Instantiates => "INSTANTIATES",
            EdgeKind::Extends => "EXTENDS",
            EdgeKind::Implements => "IMPLEMENTS",
            EdgeKind::Overrides => "OVERRIDES",
        }
    }

    /// Parses a name, case-insensitively.
    pub fn parse(s: &str) -> Option<EdgeKind> {
        Self::ALL.into_iter().find(|k| k.name().eq_ignore_ascii_case(s))
    }

    /// Kinds that say "uses": references, calls, instantiations and imports.
    pub fn is_use(self) -> bool {
        matches!(
            self,
            EdgeKind::References | EdgeKind::Calls | EdgeKind::Instantiates | EdgeKind::Imports
        )
    }

    /// Type-hierarchy kinds.
    pub fn is_hierarchy(self) -> bool {
        matches!(self, EdgeKind::Extends | EdgeKind::Implements)
    }
}

/// What a graph node is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    /// A file.
    File,
    /// A symbol from a file's outline.
    Symbol(SymbolKind),
}

/// A symbol key: the stable identity of a node across generations (GRA-004).
///
/// - Files: `file <path>`.
/// - Symbols in a known package: `cerag <manager> <package> <version> <descriptor>`, SCIP-style, where the
///   descriptor is the path inside the package and the qualified name with SCIP suffixes (`#` types,
///   `().` callables, `.` terms).
/// - Other symbols: `local <path> <qualified name>`.
///
/// Overloads that share a qualified name get `~2`, `~3` in order of appearance.
pub fn file_key(path: &str) -> String {
    format!("file {path}")
}

/// SCIP-style descriptor suffix for a symbol kind.
pub fn suffix(kind: SymbolKind) -> &'static str {
    use SymbolKind::*;
    match kind {
        Class | Interface | Trait | Struct | Enum | TypeAlias | Schema | Table => "#",
        Function | Method | Constructor | Test | Macro | Route => "().",
        Package | Module | Namespace => "/",
        _ => ".",
    }
}

/// Whether a kind can have members that are looked up through it (`T.m`, `T::new`).
pub fn is_type(kind: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(
        kind,
        Class | Interface | Trait | Struct | Enum | TypeAlias | Schema | Table
    )
}

/// Whether names can be looked up through a symbol of this kind: types, and namespaces, modules and
/// packages (`geo::Circle`, `pkg.Name`).
pub fn is_container(kind: SymbolKind) -> bool {
    is_type(kind)
        || matches!(
            kind,
            SymbolKind::Namespace | SymbolKind::Module | SymbolKind::Package
        )
}

/// Whether a kind is an interface-like supertype (`IMPLEMENTS` rather than `EXTENDS`).
pub fn is_interface(kind: SymbolKind) -> bool {
    matches!(kind, SymbolKind::Interface | SymbolKind::Trait)
}

/// Whether a kind is callable.
pub fn is_callable(kind: SymbolKind) -> bool {
    use SymbolKind::*;
    matches!(kind, Function | Method | Constructor | Test | Macro)
}

/// Where an edge was found (GRA-003): a byte range and line in the source file of the edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// Byte range in the blob.
    pub range: Range,
    /// 1-based line.
    pub line: u32,
}
