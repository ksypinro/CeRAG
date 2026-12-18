//! The context assembler (BP-19, Section 12 of the requirements).
//!
//! Given a task, seeds and a token budget, [`assemble`] builds the smallest set of repository evidence
//! that lets a model do the task, from one snapshot, with a citation on every item. It runs seven
//! stages in order (CTX-002), each logged in the manifest:
//!
//! 1. **Seed**: the caller's seeds, or the router's matches for the task text ([`Request::seeds`]).
//! 2. **Expand** ([`expand`]): related items along graph edges, by the rules for the seed's kind and
//!    the task class ([`rules`], a versioned data file).
//! 3. **Deduplicate**: overlapping ranges merged, exact duplicates removed, near-duplicate clusters
//!    collapsed to a representative (ING-052).
//! 4. **Score**: utility = relevance × rule priority × centrality.
//! 5. **Fit** ([`fit`]): one representation per item (full, elided, signature, name), chosen greedily
//!    by utility per token within category reserves, with dependency constraints, never over budget.
//! 6. **Order and render** ([`render`]): Markdown, tagged text or JSON; a stable prefix first, items
//!    grouped by file in line order.
//! 7. **Record**: the manifest of every candidate, the pack id and the snapshot token ([`snapshot`]).
//!
//! The crate reads the repository only through [`Source`], which the tool layer implements over an
//! indexed generation; it contains no logic specific to one agent or model vendor (CTX-040).

pub mod cite;
pub mod expand;
pub mod fit;
pub mod grounding;
pub mod native;
pub mod pack;
pub mod render;
pub mod rules;
pub mod snapshot;
pub mod tokens;
pub mod tune;

pub use pack::{ManifestEntry, Pack, PackItem, assemble};
pub use rules::Rules;
pub use tokens::Tokenizer;

use cerag_facts::FactSegment;
use cerag_link::LinkTable;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Task classes (Section 7.1).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TaskClass {
    /// Search and navigation.
    T1,
    /// Explanation.
    #[default]
    T2,
    /// Impact analysis.
    T3,
    /// Review.
    T4,
    /// Debugging.
    T5,
    /// Code change.
    T6,
}

impl TaskClass {
    /// Every class.
    pub const ALL: [TaskClass; 6] = [
        TaskClass::T1,
        TaskClass::T2,
        TaskClass::T3,
        TaskClass::T4,
        TaskClass::T5,
        TaskClass::T6,
    ];

    /// `T1` to `T6`.
    pub fn name(self) -> &'static str {
        match self {
            TaskClass::T1 => "T1",
            TaskClass::T2 => "T2",
            TaskClass::T3 => "T3",
            TaskClass::T4 => "T4",
            TaskClass::T5 => "T5",
            TaskClass::T6 => "T6",
        }
    }

    /// Parses `T1` to `T6`, case-insensitively.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(s))
    }

    /// Classes for which collapsed near-duplicates are always listed, because a correct change may need
    /// to update every copy (CTX-022).
    pub fn lists_similar(self) -> bool {
        matches!(self, TaskClass::T3 | TaskClass::T4 | TaskClass::T6)
    }
}

/// Output formats (CTX-041).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Markdown with fenced code blocks and citation headers.
    #[default]
    Markdown,
    /// Tag-delimited text.
    Tagged,
    /// JSON.
    Json,
}

impl Format {
    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Format::Markdown => "markdown",
            Format::Tagged => "tagged",
            Format::Json => "json",
        }
    }

    /// Parses a name.
    pub fn parse(s: &str) -> Option<Self> {
        [Format::Markdown, Format::Tagged, Format::Json]
            .into_iter()
            .find(|f| f.name() == s)
    }
}

/// The representation ladder (CTX-031), from most to least costly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// The full body.
    Full,
    /// The body with nested blocks elided.
    Elided,
    /// Signature plus documentation comment.
    Signature,
    /// Name and citation only.
    Name,
}

impl Level {
    /// Every level, richest first.
    pub const ALL: [Level; 4] = [Level::Full, Level::Elided, Level::Signature, Level::Name];

    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Level::Full => "full",
            Level::Elided => "elided",
            Level::Signature => "signature",
            Level::Name => "name",
        }
    }
}

/// Budget categories (CTX-032).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// The seeds.
    Seeds,
    /// Definitions and types.
    Definitions,
    /// Callers and usages.
    Usages,
    /// Tests.
    Tests,
    /// Configuration and documentation.
    ConfigDocs,
    /// History.
    History,
}

impl Category {
    /// Every category.
    pub const ALL: [Category; 6] = [
        Category::Seeds,
        Category::Definitions,
        Category::Usages,
        Category::Tests,
        Category::ConfigDocs,
        Category::History,
    ];

    /// snake_case name.
    pub fn name(self) -> &'static str {
        match self {
            Category::Seeds => "seeds",
            Category::Definitions => "definitions",
            Category::Usages => "usages",
            Category::Tests => "tests",
            Category::ConfigDocs => "config_docs",
            Category::History => "history",
        }
    }
}

/// A seed: where the task starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SeedTarget {
    /// A node of the link table: a file or a symbol.
    Node(u32),
    /// Lines of a file (1-based, inclusive), by file index.
    Lines {
        /// File index.
        file: u32,
        /// First line.
        start: u32,
        /// Last line.
        end: u32,
    },
    /// A configuration key.
    Key(String),
}

/// A seed with its weight and where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Seed {
    /// The target.
    pub target: SeedTarget,
    /// Relevance in (0, 1]: 1 for seeds the caller names.
    pub weight: f64,
    /// `seed` for the caller's seeds, `router` for matches of the task text.
    pub origin: String,
}

/// What the assembler is asked for (CTX-001).
#[derive(Debug, Clone)]
pub struct Request {
    /// The task text.
    pub task: String,
    /// The task class.
    pub class: TaskClass,
    /// Seeds, resolved by the caller.
    pub seeds: Vec<Seed>,
    /// Files the caller already has in view (CTX-075).
    pub focus: Vec<String>,
    /// Hard cap in tokens of the target tokenizer (CTX-030).
    pub budget: u64,
    /// Output format.
    pub format: Format,
    /// The token of an earlier pack in this session (CTX-004).
    pub snapshot: Option<String>,
    /// The effective-context ceiling of the target model, in tokens (CTX-070).
    pub ceiling: u64,
    /// Keep the full manifest in the result.
    pub manifest: bool,
}

/// What the assembler needs to know about a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileMeta {
    /// Blob id of its content in the snapshot.
    pub blob: String,
    /// Trust class code (`R2`, `D`, ...) of its content.
    pub trust: String,
    /// A test file.
    pub test: bool,
    /// Generated code.
    pub generated: bool,
    /// Vendored third-party code.
    pub vendored: bool,
    /// Language, for fences.
    pub language: Option<String>,
}

/// The snapshot the assembler reads (CTX-003): one generation, at most one overlay.
pub trait Source {
    /// The generation's link table.
    fn table(&self) -> &LinkTable;
    /// A file's facts.
    fn facts(&self, path: &str) -> Option<Arc<FactSegment>>;
    /// A file's lines, redacted and display-safe; `None` when its content is withheld.
    fn lines(&self, path: &str) -> Option<Arc<Vec<String>>>;
    /// A file's metadata.
    fn meta(&self, path: &str) -> Option<FileMeta>;
    /// The commit label citations carry: seven characters of the commit, or `worktree` for an overlay.
    fn label(&self) -> String;
    /// The generation id.
    fn generation(&self) -> String;
    /// The overlay, when the snapshot is one.
    fn overlay(&self) -> Option<String>;
    /// The repository name.
    fn repo(&self) -> String;
    /// A display-safe, one-line copy of repository metadata (paths, names, signatures).
    fn visible(&self, s: &str) -> String;
}

/// Errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextError {
    /// The rule file is not valid.
    Rules(String),
    /// A parameter is not valid.
    Invalid(String),
}

impl std::fmt::Display for ContextError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ContextError::Rules(e) => write!(f, "expansion rules: {e}"),
            ContextError::Invalid(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for ContextError {}

/// A compact citation: `path:start-end@label`, or `path@label` for a whole file (TOOL-005).
pub fn cite(path: &str, start: u32, end: u32, label: &str) -> String {
    match (start, end) {
        (0, _) => format!("{path}@{label}"),
        (s, e) if s == e => format!("{path}:{s}@{label}"),
        (s, e) => format!("{path}:{s}-{e}@{label}"),
    }
}
