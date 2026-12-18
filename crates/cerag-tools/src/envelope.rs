//! The result envelope every tool returns (TOOL-004 to TOOL-014, TOOL-030 to TOOL-032).
//!
//! - `scope` says what answered: repository, commit, generation, overlay, the tier that served the call,
//!   freshness, and the state of each index layer.
//! - `results` holds repository-derived values, each a labelled data block: its citation, its trust
//!   class and its data. Repository text appears nowhere else.
//! - `notes` holds CERAG's own factual remarks about the result. Notes never contain repository text.
//! - `omitted` and `next_cursor` describe what the token cap left out and how to get it.
//!
//! Field order is fixed and every collection is ordered, so the same call against the same generation
//! serialises to the same bytes (TOOL-007).

use crate::tokens::ModelFamily;
use cerag_core::trust::TrustClass;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much each result carries (TOOL-004).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Detail {
    /// Citations only.
    Locations,
    /// Citations with short, line-numbered excerpts.
    #[default]
    Snippets,
    /// Whole enclosing ranges.
    Full,
}

/// Index freshness (TOOL-031, INC-050).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Freshness {
    /// The answering generation is at the repository's current head.
    Fresh,
    /// Behind by more than the lagging threshold.
    Lagging,
    /// Behind by more than the stale threshold.
    Stale,
}

/// Which tier answered (TOOL-006, TOOL-030).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ServedBy {
    /// A base generation of the commit.
    Generation,
    /// The working-tree overlay over a base generation.
    Overlay,
    /// A scan of the working tree done for this call, because nothing is indexed (profile B0).
    LiveScan,
}

/// State of one index layer, as tools see it (INC-051).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LayerStatus {
    /// Built and used.
    Ready,
    /// Being built.
    Pending,
    /// Not built.
    Absent,
}

/// Per-layer state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Layers {
    /// Trigram, BM25F and symbol indexes.
    pub lexical: LayerStatus,
    /// Syntactic graph (BP-14).
    pub graph: LayerStatus,
    /// Dense vectors (BP-30).
    pub vector: LayerStatus,
    /// Precise graph from language servers or SCIP (BP-46).
    pub precise: LayerStatus,
}

/// The resolved scope of a call (TOOL-006).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Scope {
    /// Repository name.
    pub repo: String,
    /// Commit the answer reflects (the base commit for an overlay). Absent for a live scan of a
    /// repository with no commits.
    pub commit: Option<String>,
    /// Generation that answered. Absent for a live scan.
    pub generation: Option<String>,
    /// For an overlay: the base generation under it.
    pub base: Option<String>,
    /// For an overlay: its workspace.
    pub overlay: Option<String>,
    /// Which tier answered.
    pub served_by: ServedBy,
    /// Freshness against the repository's current head.
    pub freshness: Freshness,
    /// Commits between the answering commit and the current head.
    pub lag_commits: Option<u64>,
    /// Seconds the index has been behind the current head.
    pub lag_seconds: Option<u64>,
    /// Layer states.
    pub layers: Layers,
}

/// Query classes of router v0 (TOOL-050).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum QueryClass {
    /// A file path or name.
    Path,
    /// An identifier or qualified name.
    Identifier,
    /// Exact text: a quoted string, an error message, a log line or a stack frame.
    Literal,
    /// A regular expression.
    Regex,
    /// A natural-language description.
    Concept,
    /// A request to change behaviour, or a question about structure.
    Change,
    /// An issue: a long text of prose, logs and stack traces (RET-064).
    Issue,
}

/// The route a search took (TOOL-053).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Route {
    /// Query class.
    pub class: QueryClass,
    /// Retrieval paths run, in fusion order: `path`, `symbol`, `literal`, `regex`, `ranked`, `dense`,
    /// `dense_text`, `expanded`.
    pub paths: Vec<String>,
    /// `high` when one rule decided the class; `low` when several paths ran and were fused (TOOL-052).
    pub confidence: String,
    /// The caller chose the mode.
    pub overridden: bool,
}

/// One elided region inside a snippet, with its line count (TOOL-010).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Elided {
    /// First elided line.
    pub start_line: u32,
    /// Last elided line.
    pub end_line: u32,
}

/// Recent CI outcomes and their full-window counts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestHistory {
    /// Latest outcomes, newest first, up to five.
    pub results: Vec<TestOutcome>,
    /// Passes in the requested window.
    pub passes: usize,
    /// Failures in the requested window.
    pub failures: usize,
    /// Fraction of comparable pairs that disagree.
    pub flakiness: Option<f64>,
}

/// One recent result for a test.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct TestOutcome {
    /// Git commit ID.
    pub commit: String,
    /// Provider-prefixed CI run ID.
    pub run: String,
    /// Job display name.
    pub job: String,
    /// CI test result.
    pub status: String,
    /// Duration in milliseconds, if reported.
    pub duration_ms: Option<u64>,
    /// Whether a returned CI string matched the injection detector.
    #[serde(default)]
    pub suspected_injection: bool,
}

/// The payload of a result (TOOL-008). Repository-derived strings appear only here.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Data {
    /// A location without content.
    Location {
        /// Path.
        path: String,
        /// First line (0: the whole file).
        start_line: u32,
        /// Last line.
        end_line: u32,
    },
    /// Line-numbered content. `text` holds lines `start_line..=end_line` except elided regions.
    Snippet {
        /// Path.
        path: String,
        /// First line.
        start_line: u32,
        /// Last line.
        end_line: u32,
        /// Lines that matched the query.
        match_lines: Vec<u32>,
        /// Regions left out, with their lines.
        elided: Vec<Elided>,
        /// Redacted, display-safe text.
        text: String,
        /// Lines in the whole file.
        total_lines: u32,
    },
    /// Content that is not returned, and why.
    Withheld {
        /// Path.
        path: String,
        /// Reason.
        reason: String,
    },
    /// A directory entry.
    Entry {
        /// Path.
        path: String,
        /// `file` or `dir`.
        entry: String,
        /// Bytes (files) or total bytes below (directories).
        size: u64,
        /// Files below (directories).
        files: Option<u64>,
        /// Class names (files).
        classes: Vec<String>,
        /// Language (files).
        language: Option<String>,
    },
    /// A symbol.
    Symbol {
        /// Stable handle, accepted by `open` and `symbol`.
        id: String,
        /// Name.
        name: String,
        /// Qualified name.
        qualified: String,
        /// Kind.
        symbol_kind: String,
        /// Declaration up to the body.
        signature: String,
        /// Visibility, when the language has it.
        visibility: Option<String>,
        /// Documentation (first paragraph).
        doc: Option<String>,
        /// Path.
        path: String,
        /// Line of the name.
        line: u32,
        /// Last line of the definition.
        end_line: u32,
        /// Nesting depth in the outline.
        depth: u32,
        /// Language.
        language: Option<String>,
        /// Language tier.
        tier: u8,
        /// Reference and caller counts from the graph (BP-15); absent without a graph.
        uses: Option<SymbolUses>,
    },
    /// A commit.
    Commit {
        /// Commit ID.
        id: String,
        /// Author name.
        author: String,
        /// Author date, ISO 8601.
        date: String,
        /// First line of the message.
        subject: String,
        /// Paths the commit changed under the target, when it was renamed.
        path: String,
    },
    /// Blame for a line range.
    Blame {
        /// Path.
        path: String,
        /// First line.
        start_line: u32,
        /// Last line.
        end_line: u32,
        /// Commit that last changed these lines.
        commit: String,
        /// Its author.
        author: String,
        /// Its author date, ISO 8601.
        date: String,
        /// Its subject.
        subject: String,
    },
    /// A project found by its manifest.
    Project {
        /// Directory.
        path: String,
        /// Manifest file.
        manifest: String,
        /// Ecosystem; several are joined with `+` (`npm+pnpm`).
        ecosystem: String,
        /// Name, from the project graph (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Declared version (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        /// Licence (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        licence: Option<String>,
        /// Build targets by kind, e.g. `library 1, binary 2, test 3` (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        targets: Option<String>,
        /// Direct dependencies: projects and packages (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        dependencies: Option<u32>,
    },
    /// One file of the repository map with its top symbols as signatures.
    MapFile {
        /// Path.
        path: String,
        /// Language.
        language: Option<String>,
        /// Why it was chosen.
        role: String,
        /// `line: signature`, best first.
        symbols: Vec<String>,
    },
    /// Index status (CERAG metadata).
    Status {
        /// Status fields.
        status: serde_json::Value,
    },
    /// Uses of a symbol in one group: a file, an enclosing symbol, or a package (BP-15).
    References {
        /// What the group is: `file`, `symbol` or `project`.
        group_by: String,
        /// The group: a path, a symbol id, or a package.
        group: String,
        /// Uses in the group.
        count: u32,
        /// The uses.
        uses: Vec<Use>,
    },
    /// A node reached by a graph traversal (BP-15).
    GraphNode {
        /// Symbol id, or the path of a file.
        id: String,
        /// Name.
        name: String,
        /// `file` or a symbol kind.
        node_kind: String,
        /// Where it is defined.
        path: String,
        /// Line of its name.
        line: u32,
        /// Steps from the start.
        depth: u32,
        /// The edge followed to reach it, e.g. `CALLS`.
        relation: String,
        /// The weakest tier on the path from the start.
        tier: String,
        /// Where the edge was found: `path:line`.
        evidence: String,
        /// Runtime evidence kind when present.
        #[serde(skip_serializing_if = "Option::is_none")]
        evidence_kind: Option<String>,
    },
    /// A dependency of a file or directory (BP-15).
    Dependency {
        /// A path in the repository, or an external module specifier.
        target: String,
        /// `file` or `external`.
        dependency_kind: String,
        /// `out` (the target is imported) or `in` (the target imports).
        direction: String,
        /// Import statements involved.
        imports: u32,
        /// Steps from the start (transitive).
        depth: u32,
        /// Up to five files on the other side of the dependency.
        via: Vec<String>,
        /// The manifest package of the target, when known; for an external module, the declared
        /// dependency it comes from (BP-17).
        package: Option<String>,
        /// For an external module: the resolved version of its package (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        /// For an external module: its package's licence, when known (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        licence: Option<String>,
        /// For an external module: the manifest and line that declare its package (BP-17).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        manifest: Option<String>,
    },
    /// A project or package dependency from manifests and lockfiles (BP-17, GRA-070).
    Package {
        /// Package or project name.
        name: String,
        /// `project` (inside the repository) or `package`.
        dependency_kind: String,
        /// `out`: the target depends on it; `in`: it depends on the target.
        direction: String,
        /// The project on the target's side: the declaring project for `out`, the dependent for `in`.
        project: String,
        /// The declared requirement (`^1.2`, `>=2`, a path); empty for transitive dependencies.
        requirement: String,
        /// Resolved version, from a lockfile or an exact declaration.
        version: Option<String>,
        /// `prod`, `dev`, `build`, `test`, `optional` or `peer`.
        scope: String,
        /// Declared by the project (false: reached through other packages, from the lockfile).
        direct: bool,
        /// Licence, when known: the project's for `project`, the lockfile's for `package`.
        licence: Option<String>,
        /// Source registry or URL.
        registry: Option<String>,
        /// Integrity hash from the lockfile.
        integrity: Option<String>,
        /// The manifest (or lockfile) and line that declare it.
        manifest: String,
    },
    /// A syntax-level change to a symbol in one commit (BP-16).
    SymbolChange {
        /// Commit ID.
        commit: String,
        /// Author name.
        author: String,
        /// Author date, ISO 8601 UTC.
        date: String,
        /// Subject line.
        subject: String,
        /// The file in that commit.
        path: String,
        /// Qualified name; empty when no symbol changed (only other lines, or the language is not
        /// parsed).
        symbol: String,
        /// `added`, `removed`, `signature`, `body`, `formatting`, `renamed`, `moved`, or `lines`.
        change: String,
        /// The old name of a rename, or the old path of a move.
        from: Option<String>,
        /// Line of the symbol in that commit's version (0 when unknown).
        line: u32,
    },
    /// A file that changes together with the target (BP-16).
    CoChange {
        /// Path (its current name).
        path: String,
        /// Commits that changed both.
        support: u32,
        /// Support over the target's commits.
        confidence: f64,
        /// The latest commit that changed both.
        last_commit: String,
    },
    /// A test that exercises the target (BP-16).
    Test {
        /// Symbol id of the test case, or the test file's path for file-level frameworks.
        id: String,
        /// Name.
        name: String,
        /// File.
        path: String,
        /// Line of its name.
        line: u32,
        /// `pytest`, `unittest`, `go`, `cargo`, `junit`, `xunit`, `nunit`, `mstest`, `jest`,
        /// `vitest`, `gtest`, `catch2`, or empty.
        framework: String,
        /// Why it is listed, strongest first.
        signals: Vec<String>,
        /// A command that runs it, when the framework allows naming one test.
        run: Option<String>,
        /// Recent CI outcomes, if requested and available.
        #[serde(skip_serializing_if = "Option::is_none")]
        history: Option<TestHistory>,
    },
    /// A CI job and its failures (BP-47).
    Build {
        /// Git commit.
        commit: String,
        /// CI run ID with the provider prefix.
        run: String,
        /// Job name.
        job: String,
        /// Job status.
        status: String,
        /// First failed step, if reported.
        failing_step: Option<String>,
        /// Bounded, redacted diagnostics.
        failure_excerpt: Option<String>,
        /// Whether a CI string matched the injection detector.
        suspected_injection: bool,
        /// Fully qualified names of failed tests.
        failing_tests: Vec<String>,
        /// Total failed tests, including omitted names.
        failure_count: usize,
    },
    /// Code that a change to the target may affect (BP-16).
    Impact {
        /// Symbol id, or the path of a file.
        id: String,
        /// Name.
        name: String,
        /// `file` or a symbol kind.
        node_kind: String,
        /// Where it is.
        path: String,
        /// Line of its name.
        line: u32,
        /// Steps from the target.
        depth: u32,
        /// The weakest tier on the path.
        tier: String,
        /// The connecting path from the target: `relation id` steps.
        via: Vec<String>,
        /// Owners of its file.
        owners: Vec<String>,
    },
    /// An item of a context pack (BP-19).
    Context(ContextItem),
    /// A candidate a context pack left out (BP-19).
    Candidate(PackCandidate),
    /// The check of a citation in an answer (BP-20).
    CitationCheck(CitationCheck),
    /// A claim without a citation (BP-20).
    UncitedClaim(UncitedClaim),
    /// An owner of affected code (BP-16).
    Owner {
        /// `@org/team`, `@user` or an e-mail address.
        owner: String,
        /// Affected files it owns.
        files: u32,
        /// The rule that names it: `path:line` of `CODEOWNERS` or `OWNERS`.
        rule: String,
    },
    /// A pull request or issue, or one entry of one (BP-23). Text is the host's, labelled by the
    /// item's trust class.
    Artefact {
        /// `pull_request` or `issue`.
        artefact: String,
        /// Number.
        number: u64,
        /// Title.
        title: String,
        /// `open`, `closed` or `merged`.
        state: String,
        /// Labels.
        labels: Vec<String>,
        /// `body`, `comment`, `review_comment` or `review`.
        entry: String,
        /// Author login.
        author: String,
        /// Author association (`member`, `contributor`, …).
        association: String,
        /// Review decision, for reviews.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        review_state: Option<String>,
        /// Anchor file, for review comments.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// Anchor line.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        /// Last update on the host, ISO 8601.
        updated: String,
        /// Display-safe text.
        text: String,
        /// The text was cut (by the host-text cap or for this result).
        truncated: bool,
    },
}

/// One item of a context pack (BP-19, CTX-031, CTX-050).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ContextItem {
    /// Path.
    pub path: String,
    /// First line (0: the whole file).
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// `file`, a symbol kind, `use`, `config`, `doc`, `owner` or `lines`.
    pub item_kind: String,
    /// Name.
    pub name: String,
    /// Representation: `full`, `elided`, `signature` or `name`.
    pub level: String,
    /// Budget category: `seeds`, `definitions`, `usages`, `tests`, `config_docs` or `history`.
    pub category: String,
    /// The weakest tier on the path from the seed.
    pub tier: String,
    /// The rule that added it: `seed`, `<seed kind>.<EDGE>`, `uses` or `required`.
    pub rule: String,
    /// Content lines without gutters, redacted and display-safe; elided regions are marker lines.
    pub text: String,
    /// Regions left out, with their lines.
    pub elided: Vec<Elided>,
    /// Citations of near-duplicate code elsewhere (CTX-022).
    pub similar: Vec<String>,
    /// Labels: `candidate edge`, `hub`, `generated`, `vendored`, `in focus`, `content withheld`.
    pub labels: Vec<String>,
    /// Tokens of the item as rendered in the pack.
    pub tokens: u64,
}

/// A candidate a context pack left out (CTX-035, CTX-050): the overflow, and with `manifest` every
/// excluded candidate. Its citation is the handle to fetch it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PackCandidate {
    /// Path.
    pub path: String,
    /// First line (0: the whole file).
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// Kind.
    pub item_kind: String,
    /// Name.
    pub name: String,
    /// Budget category.
    pub category: String,
    /// The rule that added it.
    pub rule: String,
    /// Tier.
    pub tier: String,
    /// Tokens of its cheapest representation.
    pub tokens: u64,
    /// Why it was left out: `budget`, `covered by ...`, `near-duplicate of ...`, `merged into ...`,
    /// `below the utility threshold`.
    pub excluded: String,
}

/// The check of one citation in an answer (BP-20, CTX-061, CTX-063, CTX-065).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct CitationCheck {
    /// The citation as written, display-safe.
    pub written: String,
    /// `compact`, `uri` or `structured`.
    pub form: String,
    /// `valid`, `malformed`, `unknown_repo`, `unknown_commit`, `unknown_path`, `out_of_range`,
    /// `blob_mismatch`, `byte_mismatch`, `not_a_file` or `no_overlay`.
    pub status: String,
    /// What is wrong, or what was checked (CERAG's text).
    pub message: String,
    /// Line of the citation in the answer, 1-based.
    pub answer_line: u32,
    /// Path.
    pub path: String,
    /// First line cited (0: the whole file).
    pub start_line: u32,
    /// Last line cited.
    pub end_line: u32,
    /// The full commit, when the label resolved; empty for the working tree.
    pub commit: String,
    /// Blob id of the file at that commit, when known.
    pub blob: Option<String>,
    /// Lines in the file, when it was read.
    pub file_lines: Option<u32>,
    /// A citation into the working-tree overlay: uncommitted, never a commit citation (CTX-065).
    pub uncommitted: bool,
    /// The citation named no commit and was checked against the scope.
    pub implicit: bool,
    /// The commit is the scope's commit.
    pub current: bool,
    /// The quote check of code attributed to this citation: `matches`, `mismatch`, or absent.
    pub quotes: Vec<String>,
    /// The URI form, for a valid citation into a commit.
    pub uri: Option<String>,
}

/// A block of an answer that makes a repository claim without a citation (BP-20, CTX-062).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct UncitedClaim {
    /// Line in the answer, 1-based.
    pub answer_line: u32,
    /// `paragraph`, `item` or `row`.
    pub block: String,
    /// The block's first 160 characters, display-safe.
    pub excerpt: String,
}

/// The header of a context pack (BP-19, CTX-043): `context_pack` results only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct PackHeader {
    /// Pack id, a hash of the inputs, the generation and the rules (CTX-051).
    pub id: String,
    /// Task class.
    pub task_class: String,
    /// Format of the rendered pack.
    pub format: String,
    /// Requested budget.
    pub budget_tokens: u64,
    /// Tokens of the rendered pack, by `tokenizer`.
    pub used_tokens: u64,
    /// Tokenizer that measured it.
    pub tokenizer: String,
    /// Candidates considered.
    pub candidates: u64,
    /// Items included.
    pub included: u64,
    /// Candidates left out.
    pub omitted: u64,
    /// Signed snapshot token: pass it as `snapshot` to the next `context_pack` call (CTX-004).
    pub snapshot: String,
    /// The `snapshot` passed in named another generation.
    pub generation_changed: bool,
    /// Files of that snapshot whose content changed since; each is a result with reason `changed`.
    pub changed: u64,
    /// Files of that snapshot no longer in the graph.
    pub removed: u64,
    /// Session tokens retrieved through packs, this one included (CTX-070).
    pub session_tokens: u64,
    /// The effective-context ceiling the session is measured against.
    pub ceiling_tokens: u64,
    /// The focus files already hold what the task needs; the pack is near-empty (CTX-075).
    pub near_empty: bool,
    /// Rule-file version and hash.
    pub rules: String,
    /// The pack in a provider's native citable form, when `native` asked for one (CTX-078): for
    /// `anthropic`, `{format, blocks, lines}` with one `search_result` block per item and each text
    /// block's first and last line, so `search_result_location` citations map back to lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<serde_json::Value>,
    /// The rendered pack (the text rendering of this result).
    #[serde(skip)]
    #[schemars(skip)]
    pub text: String,
}

/// How much a symbol is used, from the graph (BP-15). Counts only edges this index can see; with
/// permissions (BP-24) they will count only readable code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SymbolUses {
    /// Resolved uses: references, calls, instantiations and imports.
    pub references: u32,
    /// Distinct resolved callers.
    pub callers: u32,
    /// Uses that are only candidates (name matches, dynamic dispatch).
    pub candidates: u32,
}

/// One use of a symbol (BP-15).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Use {
    /// Path of the use.
    pub path: String,
    /// Line of the use.
    pub line: u32,
    /// `call`, `reference`, `import`, `instantiate`, `inherit` or `override`.
    pub role: String,
    /// `resolved` or `candidate`.
    pub tier: String,
    /// Runtime evidence kind when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub evidence_kind: Option<String>,
    /// The symbol the use is in, by id; absent at module level.
    pub from: Option<String>,
    /// The source line, redacted and display-safe; absent when the content is withheld.
    pub text: Option<String>,
}

/// One result: a labelled data block (TOOL-005, TOOL-008).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Item {
    /// Compact citation, `path:start-end@commit`, accepted verbatim by `open`.
    pub citation: String,
    /// Symbol handle, when the result is a symbol: accepted verbatim by `open` and `symbol`.
    pub id: Option<String>,
    /// Trust class of the data.
    pub trust: TrustClass,
    /// File classes.
    pub class: Vec<String>,
    /// The data.
    pub data: Data,
    /// Rank score, rounded to four places.
    pub score: Option<f64>,
    /// Why it matched.
    pub reason: Option<String>,
    /// The project of the result's file (GRA-072). `search` fills it with `detail: full`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// The licence expression of the result's file: its SPDX header, else its project's (CON-040).
    /// `search` fills it with `detail: full`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub licence: Option<String>,
}

/// A tool result (TOOL-006, TOOL-011, TOOL-012).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct Envelope {
    /// What answered.
    pub scope: Scope,
    /// The route a search took.
    pub route: Option<Route>,
    /// Labelled results.
    pub results: Vec<Item>,
    /// Near misses, when there are no results (TOOL-014). Labelled like results.
    pub near: Vec<Item>,
    /// Results left out by the token cap or the limit.
    pub omitted: u64,
    /// Pass as `cursor` to get the next page.
    pub next_cursor: Option<String>,
    /// Estimated tokens of this result for `token_family`.
    pub tokens: u64,
    /// Tokenizer family of the estimate.
    pub token_family: ModelFamily,
    /// CERAG's own remarks. Never repository text.
    pub notes: Vec<String>,
    /// Trace ID, when the caller sent trace context.
    pub trace_id: Option<String>,
    /// The pack header, for `context_pack` (BP-19).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack: Option<Box<PackHeader>>,
}

/// Error codes (TOOL-009, TOOL-046). The CLI maps them to exit codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// A parameter is missing, unknown or out of range.
    InvalidParams,
    /// A path, symbol, commit or tool does not exist.
    NotFound,
    /// The requested capability is not available for this repository.
    Unavailable,
    /// `require_fresh` was set and the index is not fresh.
    NotFresh,
    /// CERAG failed.
    Internal,
}

impl ErrorCode {
    /// Stable CLI exit code.
    pub fn exit_code(self) -> u8 {
        match self {
            ErrorCode::InvalidParams => 2,
            ErrorCode::NotFound => 3,
            ErrorCode::Unavailable | ErrorCode::NotFresh => 4,
            ErrorCode::Internal => 5,
        }
    }
}

/// An actionable tool error (TOOL-009).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
pub struct ToolError {
    /// Error class.
    pub code: ErrorCode,
    /// What was wrong and what to do next. CERAG's text only.
    pub message: String,
    /// The parameter at fault.
    pub parameter: Option<String>,
    /// Values the parameter accepts.
    pub accepted: Vec<String>,
    /// Closest matches for an unknown path or symbol, labelled like results.
    pub near: Vec<Item>,
    /// The scope, when it was resolved before the error.
    pub scope: Option<Box<Scope>>,
}

impl ToolError {
    /// A new error.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            parameter: None,
            accepted: Vec::new(),
            near: Vec::new(),
            scope: None,
        }
    }

    /// An invalid parameter, naming it and what it accepts.
    pub fn param(name: &str, message: impl Into<String>, accepted: &[&str]) -> Self {
        Self {
            parameter: Some(name.to_string()),
            accepted: accepted.iter().map(|s| s.to_string()).collect(),
            ..Self::new(ErrorCode::InvalidParams, message)
        }
    }

    /// An internal failure.
    pub fn internal(e: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::Internal, format!("internal error: {e}"))
    }

    /// Adds near matches.
    pub fn with_near(mut self, near: Vec<Item>) -> Self {
        self.near = near;
        self
    }

    /// Adds the scope.
    pub fn with_scope(mut self, scope: Scope) -> Self {
        self.scope = Some(Box::new(scope));
        self
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ToolError {}

/// Rounds a score so serialisation is stable across platforms.
pub fn round_score(s: f64) -> f64 {
    (s * 10_000.0).round() / 10_000.0
}
