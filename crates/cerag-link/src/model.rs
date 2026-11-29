//! Graph vocabulary: tiers, edge kinds, symbol keys (GRA-002 to GRA-004, GRA-010).

use cerag_facts::{Range, SymbolKind};
use serde::{Deserialize, Serialize};

/// The version of the link step's output. It is part of every memo key and of the extractor recorded on
/// each edge (GRA-003).
pub const LINK_VERSION: u32 = 5;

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
    /// A test case (or a test file) to the code it exercises (GRA-050).
    Tests,
    /// A documentation section (or file) to the code, file or document it links to or names (ING-033).
    Documents,
}

impl EdgeKind {
    /// Every kind, in order.
    pub const ALL: [EdgeKind; 11] = [
        EdgeKind::Contains,
        EdgeKind::Defines,
        EdgeKind::Imports,
        EdgeKind::References,
        EdgeKind::Calls,
        EdgeKind::Instantiates,
        EdgeKind::Extends,
        EdgeKind::Implements,
        EdgeKind::Overrides,
        EdgeKind::Tests,
        EdgeKind::Documents,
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
            EdgeKind::Tests => "TESTS",
            EdgeKind::Documents => "DOCUMENTS",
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

/// The resolution rule that produced an edge (GRA-082: any edge can be explained).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// A file defines or a symbol contains another.
    Structure,
    /// An import statement names the target.
    Import,
    /// A local scope binds the name to a symbol of the same file.
    LocalScope,
    /// A member of the enclosing type (an implicit receiver).
    EnclosingMember,
    /// A module-level name of the same file.
    SameFile,
    /// A name visible through the same package, an enclosing namespace, an included header or a
    /// wildcard import.
    VisibleScope,
    /// A module-level name matched anywhere in the language family.
    GlobalName,
    /// The only definition of a C function (one global namespace).
    UniqueCFunction,
    /// A member of `self`, `this` or `Self`.
    SelfMember,
    /// An override in a subtype that dynamic dispatch may reach.
    Dispatch,
    /// A member of a supertype (`super`, `base`).
    SuperMember,
    /// A module-level name of a qualifying module or package.
    ModuleMember,
    /// A member of a qualifying type or namespace.
    TypeMember,
    /// A member of that name on a receiver whose type is unknown.
    AnyMember,
    /// A reference to a module as a whole.
    ModuleReference,
    /// A declared supertype.
    Hierarchy,
    /// A method with the same name in a supertype.
    Override,
    /// A test case uses it.
    TestCall,
    /// A test file imports it.
    TestImport,
    /// The test's name points at it (`test_store.py` and `store.py`, `test_parse` and `parse`).
    TestNaming,
    /// A documentation link names the path.
    DocLink,
    /// A code span in documentation names it.
    DocMention,
    /// A SCIP occurrence or symbol relationship.
    Scip,
}

impl Rule {
    /// Every rule, in order (its position is its stored code).
    pub const ALL: [Rule; 23] = [
        Rule::Structure,
        Rule::Import,
        Rule::LocalScope,
        Rule::EnclosingMember,
        Rule::SameFile,
        Rule::VisibleScope,
        Rule::GlobalName,
        Rule::UniqueCFunction,
        Rule::SelfMember,
        Rule::Dispatch,
        Rule::SuperMember,
        Rule::ModuleMember,
        Rule::TypeMember,
        Rule::AnyMember,
        Rule::ModuleReference,
        Rule::Hierarchy,
        Rule::Override,
        Rule::TestCall,
        Rule::TestImport,
        Rule::TestNaming,
        Rule::DocLink,
        Rule::DocMention,
        Rule::Scip,
    ];

    /// What the rule means, for people.
    pub fn describe(self) -> &'static str {
        match self {
            Rule::Structure => "the file defines it, or the symbol contains it",
            Rule::Import => "an import statement names it",
            Rule::LocalScope => "a local scope in the same file binds the name to it",
            Rule::EnclosingMember => "it is a member of the enclosing type (implicit receiver)",
            Rule::SameFile => "it is the module-level name of the same file",
            Rule::VisibleScope => {
                "it is visible through the same package, an enclosing namespace, an included header or a wildcard import"
            }
            Rule::GlobalName => {
                "a module-level symbol of that name elsewhere in the language family (name match only)"
            }
            Rule::UniqueCFunction => "the only definition of that C function (C has one global namespace)",
            Rule::SelfMember => "a member of `self` or `this`: the enclosing type or its supertypes",
            Rule::Dispatch => "an override in a subtype that dynamic dispatch may call",
            Rule::SuperMember => "a member of a supertype (`super` or `base`)",
            Rule::ModuleMember => "a module-level name of the qualifying module or package",
            Rule::TypeMember => "a member of the qualifying type or namespace",
            Rule::AnyMember => "any member of that name: the receiver's type is unknown",
            Rule::ModuleReference => "a reference to the module as a whole",
            Rule::Hierarchy => "a supertype the type's declaration names",
            Rule::Override => "a supertype member with the same name",
            Rule::TestCall => "the test calls, constructs or references it",
            Rule::TestImport => "the test file imports it",
            Rule::TestNaming => "the test's name follows the naming convention for it (name match only)",
            Rule::DocLink => "a documentation link names the path",
            Rule::DocMention => {
                "a code span in documentation names it (a unique qualified name is resolved, a bare name a candidate)"
            }
            Rule::Scip => "the SCIP index resolves the occurrence or declares the relationship",
        }
    }

    /// Snake-case name.
    pub fn name(self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_default()
    }

    /// Stored code.
    pub fn code(self) -> u8 {
        Self::ALL.iter().position(|r| *r == self).unwrap_or(0) as u8
    }

    /// From a stored code.
    pub fn from_code(c: u8) -> Rule {
        Self::ALL.get(c as usize).copied().unwrap_or(Rule::Structure)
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
