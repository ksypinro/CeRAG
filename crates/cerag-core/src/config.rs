//! Per-repository configuration: the `.cerag.yaml` file.
//!
//! The Rust types in this module are the source of truth. The JSON Schema in
//! `docs/schema/cerag-config.schema.json` is generated from them ([`schema_json`]) and a test keeps the
//! two in step. Every key has a default and a description, and unknown keys are errors.
//!
//! [`parse_yaml`] reads and validates a file. [`PathClassifier`] answers "would this path be indexed,
//! and why not" from the configured globs; it is the configuration-level part of classification.
//! Content-based detection (generated-file headers, minified code, secrets) arrives with BP-07.

use crate::budget::{Autonomy, BudgetOverride, TaskClass, effective_budget};
use crate::flags::{self, FlagScope};
use globset::{Glob, GlobSet, GlobSetBuilder};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

/// File name of the per-repository configuration.
pub const FILE_NAME: &str = ".cerag.yaml";

/// Current schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Tier 1 languages (`requirement.md` ING-009).
pub const TIER1_LANGUAGES: &[&str] = &[
    "c",
    "cpp",
    "csharp",
    "go",
    "java",
    "javascript",
    "kotlin",
    "python",
    "rust",
    "typescript",
];

/// Per-repository configuration (`.cerag.yaml`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(title = "CERAG repository configuration")]
pub struct RepoConfig {
    /// Schema version of this file. Must be 1.
    pub version: u32,
    /// Which branches and how much history to index.
    pub scope: ScopeConfig,
    /// Language support settings.
    pub languages: LanguagesConfig,
    /// Path rules that decide how files are treated before any other processing.
    pub classification: ClassificationConfig,
    /// How to build and test the repository. Used by the sandbox and verification (BP-35).
    pub build: BuildConfig,
    /// Retrieval profile and semantic-search settings.
    pub retrieval: RetrievalConfig,
    /// Budget overrides per task class, within the contract maximums.
    pub budgets: BudgetOverrides,
    /// Whether and how agents may change code in this repository.
    pub change: ChangeConfig,
    /// Verification gate settings.
    pub verification: VerificationConfig,
    /// Where code ownership comes from.
    pub owners: OwnersConfig,
    /// Feature-flag overrides for this repository. Only repository-scoped flags may be set here.
    pub flags: BTreeMap<String, bool>,
}

impl Default for RepoConfig {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            scope: ScopeConfig::default(),
            languages: LanguagesConfig::default(),
            classification: ClassificationConfig::default(),
            build: BuildConfig::default(),
            retrieval: RetrievalConfig::default(),
            budgets: BudgetOverrides::default(),
            change: ChangeConfig::default(),
            verification: VerificationConfig::default(),
            owners: OwnersConfig::default(),
            flags: BTreeMap::new(),
        }
    }
}

/// Which branches and how much history to index (CON-014).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ScopeConfig {
    /// Branch selection. The default branch is always indexed.
    pub branches: BranchesConfig,
    /// History depth and age limits.
    pub history: HistoryConfig,
}

/// Branch selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BranchesConfig {
    /// Extra branches to index at all times, in addition to the default branch.
    pub always: Vec<String>,
    /// Index every protected branch.
    pub protected: bool,
    /// How open pull requests are indexed.
    pub pull_requests: PullRequestMode,
}

impl Default for BranchesConfig {
    fn default() -> Self {
        Self {
            always: Vec::new(),
            protected: true,
            pull_requests: PullRequestMode::Overlay,
        }
    }
}

/// How open pull requests are indexed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PullRequestMode {
    /// As overlays on the merge-base generation.
    Overlay,
    /// Not indexed.
    None,
}

/// History depth and age limits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    /// `full`, or the number of most recent commits to index on the default branch.
    pub default_branch_depth: HistoryDepth,
    /// Ignore commits older than this many days.
    pub max_age_days: u32,
}

impl Default for HistoryConfig {
    fn default() -> Self {
        Self {
            default_branch_depth: HistoryDepth::FULL,
            max_age_days: 1825,
        }
    }
}

/// History depth: the whole history or a number of commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum HistoryDepth {
    /// `full`: the whole history.
    Full(FullHistory),
    /// The number of most recent commits.
    Commits(u32),
}

/// The literal `full`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum FullHistory {
    /// The whole history.
    Full,
}

impl HistoryDepth {
    /// The whole history.
    pub const FULL: HistoryDepth = HistoryDepth::Full(FullHistory::Full);
}

/// Language support settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct LanguagesConfig {
    /// Tier 1 languages to support fully in this repository. Empty means every supported Tier 1
    /// language. Allowed values: c, cpp, csharp, go, java, javascript, kotlin, python, rust,
    /// typescript.
    pub tier1: Vec<String>,
}

/// Path rules (globs, relative to the repository root). The first matching rule wins, checked in the
/// order ignore, sensitive, generated, vendored.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ClassificationConfig {
    /// Paths that are not indexed at all.
    pub ignore: Vec<String>,
    /// Paths holding secrets or credentials: indexed by path only, content never leaves the index plane.
    pub sensitive: Vec<String>,
    /// Generated code: searchable, definitions only in the graph, never embedded.
    pub generated: Vec<String>,
    /// Vendored third-party code: hidden from results unless requested, never embedded.
    pub vendored: Vec<String>,
}

/// How to build and test the repository. Commands run only inside the sandbox.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BuildConfig {
    /// Path to an environment definition, for example `.devcontainer/devcontainer.json`.
    pub environment: Option<String>,
    /// Command that installs dependencies.
    pub install: Option<String>,
    /// Command that builds the repository.
    pub build: Option<String>,
    /// Command that runs the whole test suite.
    pub test: Option<String>,
    /// Command that runs selected tests; `{files}` is replaced by the test files.
    pub test_targeted: Option<String>,
    /// Command that runs linters.
    pub lint: Option<String>,
    /// Command that checks formatting; `{files}` is replaced by the changed files.
    pub format_check: Option<String>,
    /// Command that runs the type checker.
    pub typecheck: Option<String>,
    /// Network access during dependency installation.
    pub network: BuildNetwork,
}

/// Network access during dependency installation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BuildNetwork {
    /// Package registry hostnames the install step may reach. Tests always run with the network closed.
    pub registries: Vec<String>,
}

/// Retrieval settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RetrievalConfig {
    /// Retrieval profile (B0 to B8). Layers above the ones that have passed their gates fall back.
    pub profile: Profile,
    /// Semantic retrieval and external model processing.
    pub semantic: SemanticConfig,
}

/// Retrieval profiles (`requirement.md` RET-001, RET-061).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema)]
pub enum Profile {
    /// Shell tools only.
    B0,
    /// Trigram index, BM25F and symbol search.
    #[default]
    B1,
    /// B1 plus syntactic graph tools.
    B2,
    /// B2 plus dense retrieval.
    B3,
    /// B3 plus reranking.
    B4,
    /// B4 plus graph-expanded context packs.
    B5,
    /// B5 plus the precise graph.
    B6,
    /// B6 plus learned routing and ranking.
    B7,
    /// B7 plus the retrieval subagent.
    B8,
}

/// Semantic retrieval and external model processing (SEC-065).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct SemanticConfig {
    /// Enable dense retrieval for this repository.
    pub enabled: bool,
    /// Which external model providers may receive this repository's content.
    pub external_processing: ExternalProcessing,
}

/// Which external providers may receive repository content.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalProcessing {
    /// No external provider; self-hosted models only.
    #[default]
    None,
    /// External providers for embeddings and reranking only.
    EmbeddingsOnly,
    /// External providers for embeddings, reranking and generation.
    InferenceAllowed,
}

/// Budget overrides per task class. Unset classes keep the contract defaults.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BudgetOverrides {
    /// Search and navigation.
    #[serde(rename = "T1")]
    pub t1: Option<BudgetOverride>,
    /// Explanation.
    #[serde(rename = "T2")]
    pub t2: Option<BudgetOverride>,
    /// Impact analysis.
    #[serde(rename = "T3")]
    pub t3: Option<BudgetOverride>,
    /// Review.
    #[serde(rename = "T4")]
    pub t4: Option<BudgetOverride>,
    /// Debugging.
    #[serde(rename = "T5")]
    pub t5: Option<BudgetOverride>,
    /// Code change.
    #[serde(rename = "T6")]
    pub t6: Option<BudgetOverride>,
}

impl BudgetOverrides {
    /// The override for a class, if any.
    pub fn get(&self, class: TaskClass) -> Option<&BudgetOverride> {
        match class {
            TaskClass::T1 => self.t1.as_ref(),
            TaskClass::T2 => self.t2.as_ref(),
            TaskClass::T3 => self.t3.as_ref(),
            TaskClass::T4 => self.t4.as_ref(),
            TaskClass::T5 => self.t5.as_ref(),
            TaskClass::T6 => self.t6.as_ref(),
        }
    }
}

/// Whether and how agents may change code.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ChangeConfig {
    /// Allow write actions in this repository. Requires the owners' opt-in (REL-052).
    pub enabled: bool,
    /// Highest autonomy level allowed. Levels above A0 require `enabled: true`.
    pub autonomy: Autonomy,
    /// Task categories agents may take on, for example `tests`, `docs`, `small-fix`.
    pub allowed_task_categories: Vec<String>,
    /// Largest pull request an agent may open, in changed lines.
    pub max_changed_lines: u32,
    /// Largest pull request an agent may open, in changed files.
    pub max_changed_files: u32,
    /// Paths whose changes need elevated human review (VER-073).
    pub protected_paths: Vec<String>,
    /// Agent instruction files (SEC-012).
    pub instruction_files: InstructionFiles,
}

impl Default for ChangeConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            autonomy: Autonomy::A0,
            allowed_task_categories: Vec::new(),
            max_changed_lines: 400,
            max_changed_files: 20,
            protected_paths: [
                ".github/**",
                ".gitlab-ci.yml",
                "**/CODEOWNERS",
                "**/AGENTS.md",
                "**/CLAUDE.md",
                "**/.cursorrules",
                "SECURITY.md",
            ]
            .map(String::from)
            .to_vec(),
            instruction_files: InstructionFiles::default(),
        }
    }
}

/// Agent instruction files. Untrusted by default (SEC-012).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct InstructionFiles {
    /// Paths of instruction files that may be loaded as convention data. Empty loads none.
    pub load: Vec<String>,
    /// Where loaded files may come from.
    pub from: InstructionSource,
}

/// Where instruction files may come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum InstructionSource {
    /// Only from a protected branch of this repository.
    #[default]
    ProtectedBranchOnly,
}

/// Verification settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct VerificationConfig {
    /// Gate settings.
    pub gates: GatesConfig,
}

/// Gate settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GatesConfig {
    /// Changed-line coverage gate (VER-060).
    pub changed_line_coverage: CoverageGate,
    /// Dependency and licence gate (VER-050 to VER-057).
    pub dependencies: DependencyGate,
}

/// How a gate's result is used.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum GateMode {
    /// Failing blocks the change.
    Blocking,
    /// Failing is reported as a warning.
    #[default]
    Warning,
    /// Reported for information only.
    Informational,
}

/// Changed-line coverage gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct CoverageGate {
    /// Required share of changed executable lines covered by tests, from 0 to 1.
    pub threshold: f64,
    /// How the result is used.
    pub mode: GateMode,
}

impl Default for CoverageGate {
    fn default() -> Self {
        Self {
            threshold: 0.8,
            mode: GateMode::Warning,
        }
    }
}

/// Dependency and licence gate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct DependencyGate {
    /// Minimum age of a newly added package version, in days.
    pub min_package_age_days: u32,
    /// SPDX licence identifiers that are allowed.
    pub license_allow: Vec<String>,
    /// SPDX licence identifiers that need human review.
    pub license_review: Vec<String>,
    /// SPDX licence identifiers that are blocked.
    pub license_deny: Vec<String>,
}

impl Default for DependencyGate {
    fn default() -> Self {
        let v = |xs: &[&str]| xs.iter().map(|s| s.to_string()).collect();
        Self {
            min_package_age_days: 30,
            license_allow: v(&["Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "MIT"]),
            license_review: v(&["MPL-2.0"]),
            license_deny: v(&[
                "AGPL-3.0-only",
                "AGPL-3.0-or-later",
                "GPL-3.0-only",
                "GPL-3.0-or-later",
            ]),
        }
    }
}

/// Where code ownership comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct OwnersConfig {
    /// Code-owners file name, looked up in the root, `.github/` and `docs/`.
    pub source: String,
}

impl Default for OwnersConfig {
    fn default() -> Self {
        Self {
            source: "CODEOWNERS".into(),
        }
    }
}

/// One problem in a configuration file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigIssue {
    /// Dotted path of the offending key, for example `change.autonomy`.
    pub path: String,
    /// What is wrong and how to fix it.
    pub message: String,
}

impl fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.path.is_empty() {
            write!(f, "{}", self.message)
        } else {
            write!(f, "{}: {}", self.path, self.message)
        }
    }
}

/// A configuration that could not be read or is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    /// Every problem found.
    pub issues: Vec<ConfigIssue>,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, issue) in self.issues.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{issue}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigError {}

/// Parses and validates a `.cerag.yaml` file. An empty file means all defaults.
pub fn parse_yaml(text: &str) -> Result<RepoConfig, ConfigError> {
    let cfg: RepoConfig = if text.trim().is_empty() {
        RepoConfig::default()
    } else {
        serde_norway::from_str(text).map_err(|e| ConfigError {
            issues: vec![ConfigIssue {
                path: String::new(),
                message: e.to_string(),
            }],
        })?
    };
    let issues = cfg.validate();
    if issues.is_empty() {
        Ok(cfg)
    } else {
        Err(ConfigError { issues })
    }
}

fn check_globs(path: &str, globs: &[String], issues: &mut Vec<ConfigIssue>) {
    for (i, g) in globs.iter().enumerate() {
        if let Err(e) = Glob::new(g) {
            issues.push(ConfigIssue {
                path: format!("{path}[{i}]"),
                message: format!("invalid glob `{g}`: {e}"),
            });
        }
    }
}

impl RepoConfig {
    /// Checks everything the types cannot express. Returns every problem found.
    pub fn validate(&self) -> Vec<ConfigIssue> {
        let mut issues = Vec::new();
        let mut push = |path: &str, message: String| {
            issues.push(ConfigIssue {
                path: path.into(),
                message,
            })
        };

        if self.version != SCHEMA_VERSION {
            push(
                "version",
                format!(
                    "unsupported version {}; this build reads version {SCHEMA_VERSION}",
                    self.version
                ),
            );
        }
        for (i, lang) in self.languages.tier1.iter().enumerate() {
            if !TIER1_LANGUAGES.contains(&lang.as_str()) {
                push(
                    &format!("languages.tier1[{i}]"),
                    format!("`{lang}` is not a Tier 1 language"),
                );
            }
        }
        if let HistoryDepth::Commits(0) = self.scope.history.default_branch_depth {
            push(
                "scope.history.default_branch_depth",
                "must be `full` or a positive number of commits".into(),
            );
        }
        for class in TaskClass::ALL {
            if let Some(o) = self.budgets.get(class)
                && let Err(errs) = effective_budget(class, o)
            {
                for e in errs {
                    push(&format!("budgets.{class}.{}", e.field), e.message);
                }
            }
        }
        let c = &self.change;
        if c.autonomy > Autonomy::A0 && !c.enabled {
            push(
                "change.autonomy",
                format!("{:?} needs `change.enabled: true`", c.autonomy),
            );
        }
        if c.max_changed_lines == 0 || c.max_changed_files == 0 {
            push(
                "change",
                "max_changed_lines and max_changed_files must be positive".into(),
            );
        }
        let cov = self.verification.gates.changed_line_coverage.threshold;
        if !(0.0..=1.0).contains(&cov) {
            push(
                "verification.gates.changed_line_coverage.threshold",
                format!("{cov} is not between 0 and 1"),
            );
        }
        let deps = &self.verification.gates.dependencies;
        for l in &deps.license_allow {
            if deps.license_deny.contains(l) || deps.license_review.contains(l) {
                push(
                    "verification.gates.dependencies",
                    format!("licence `{l}` is in more than one list"),
                );
            }
        }
        for name in self.flags.keys() {
            match flags::spec(name) {
                Err(e) => push(&format!("flags.{name}"), e.to_string()),
                Ok(spec) if spec.scope != FlagScope::Repository => push(
                    &format!("flags.{name}"),
                    format!(
                        "this flag is {:?}-scoped and cannot be set per repository",
                        spec.scope
                    ),
                ),
                Ok(_) => {}
            }
        }
        let cl = &self.classification;
        check_globs("classification.ignore", &cl.ignore, &mut issues);
        check_globs("classification.sensitive", &cl.sensitive, &mut issues);
        check_globs("classification.generated", &cl.generated, &mut issues);
        check_globs("classification.vendored", &cl.vendored, &mut issues);
        check_globs("change.protected_paths", &c.protected_paths, &mut issues);
        check_globs(
            "change.instruction_files.load",
            &c.instruction_files.load,
            &mut issues,
        );
        issues
    }
}

/// The JSON Schema for `.cerag.yaml`, pretty-printed, with a trailing newline.
pub fn schema_json() -> String {
    let schema = schemars::schema_for!(RepoConfig);
    serde_json::to_string_pretty(&schema).expect("schema serialises") + "\n"
}

/// How a path is treated, decided from configuration and built-in path rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PathClass {
    /// Indexed normally.
    Source,
    /// Not indexed.
    Ignored,
    /// Indexed by path only.
    Sensitive,
    /// Generated code.
    Generated,
    /// Vendored third-party code.
    Vendored,
}

impl PathClass {
    /// Lowercase name.
    pub fn name(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Ignored => "ignored",
            Self::Sensitive => "sensitive",
            Self::Generated => "generated",
            Self::Vendored => "vendored",
        }
    }
}

const BUILTIN_SENSITIVE: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/*.pem",
    "**/*.key",
    "**/id_rsa",
    "**/id_ed25519",
    "**/.npmrc",
    "**/.pypirc",
];
const BUILTIN_GENERATED: &[&str] = &[
    "**/*.min.js",
    "**/*.min.css",
    "**/*.pb.go",
    "**/*_pb2.py",
    "**/*.g.dart",
];
const BUILTIN_VENDORED: &[&str] = &[
    "vendor/**",
    "**/vendor/**",
    "third_party/**",
    "**/third_party/**",
    "**/node_modules/**",
];

struct RuleSet {
    class: PathClass,
    set: GlobSet,
    labels: Vec<String>,
}

/// Classifies paths using the configured globs plus a small set of built-in path rules.
///
/// Order: configured ignore, sensitive, generated, vendored; then built-in sensitive, generated,
/// vendored. The first match wins and is reported as the reason.
pub struct PathClassifier {
    rules: Vec<RuleSet>,
}

impl PathClassifier {
    /// Builds a classifier. The configuration must already be valid.
    pub fn new(cfg: &RepoConfig) -> Result<Self, ConfigError> {
        let cl = &cfg.classification;
        let configured = [
            (PathClass::Ignored, "classification.ignore", &cl.ignore),
            (PathClass::Sensitive, "classification.sensitive", &cl.sensitive),
            (PathClass::Generated, "classification.generated", &cl.generated),
            (PathClass::Vendored, "classification.vendored", &cl.vendored),
        ];
        let mut rules = Vec::new();
        for (class, key, globs) in configured {
            let labelled: Vec<(String, &str)> = globs
                .iter()
                .enumerate()
                .map(|(i, g)| (format!("{key}[{i}] `{g}`"), g.as_str()))
                .collect();
            rules.push(Self::build(class, labelled)?);
        }
        let builtin = [
            (PathClass::Sensitive, "sensitive", BUILTIN_SENSITIVE),
            (PathClass::Generated, "generated", BUILTIN_GENERATED),
            (PathClass::Vendored, "vendored", BUILTIN_VENDORED),
        ];
        for (class, name, globs) in builtin {
            let labelled = globs
                .iter()
                .map(|g| (format!("built-in {name} rule `{g}`"), *g))
                .collect();
            rules.push(Self::build(class, labelled)?);
        }
        Ok(Self { rules })
    }

    fn build(class: PathClass, globs: Vec<(String, &str)>) -> Result<RuleSet, ConfigError> {
        let mut b = GlobSetBuilder::new();
        let mut labels = Vec::new();
        for (label, g) in globs {
            let glob = Glob::new(g).map_err(|e| ConfigError {
                issues: vec![ConfigIssue {
                    path: label.clone(),
                    message: e.to_string(),
                }],
            })?;
            b.add(glob);
            labels.push(label);
        }
        let set = b.build().map_err(|e| ConfigError {
            issues: vec![ConfigIssue {
                path: String::new(),
                message: e.to_string(),
            }],
        })?;
        Ok(RuleSet { class, set, labels })
    }

    /// Classifies a repository-relative path with `/` separators. Returns the class and, unless the
    /// class is [`PathClass::Source`], the rule that matched.
    pub fn classify(&self, path: &str) -> (PathClass, Option<&str>) {
        for r in &self.rules {
            if let Some(&i) = r.set.matches(path).first() {
                return (r.class, Some(r.labels[i].as_str()));
            }
        }
        (PathClass::Source, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APPENDIX_B: &str = r#"
version: 1
scope:
  branches:
    always: [main]
    protected: true
    pull_requests: overlay
  history:
    default_branch_depth: full
    max_age_days: 1825
languages:
  tier1: [typescript, python, go]
classification:
  ignore:    ["**/fixtures/large/**"]
  generated: ["**/*.pb.go", "api/gen/**"]
  vendored:  ["third_party/**"]
  sensitive: ["**/.env*", "deploy/secrets/**"]
build:
  environment: .devcontainer/devcontainer.json
  install: "pnpm install --frozen-lockfile"
  test: "pnpm -r test"
  test_targeted: "pnpm vitest run {files}"
  network:
    registries: ["registry.npmjs.org"]
retrieval:
  profile: B5
  semantic:
    enabled: true
    external_processing: embeddings-only
budgets:
  T6: { tool_calls: 150, wall_clock_s: 2700, cost_usd: 8.0 }
change:
  enabled: false
  allowed_task_categories: [tests, docs, small-fix]
  max_changed_lines: 400
  max_changed_files: 20
  protected_paths: [".github/**", "infra/**", "**/auth/**", "AGENTS.md", "CODEOWNERS"]
  instruction_files:
    load: ["AGENTS.md"]
    from: protected-branch-only
verification:
  gates:
    changed_line_coverage: { threshold: 0.80, mode: warning }
    dependencies:
      min_package_age_days: 30
      license_allow:  [MIT, Apache-2.0, BSD-3-Clause, ISC]
      license_review: [MPL-2.0]
      license_deny:   [AGPL-3.0-only]
owners:
  source: CODEOWNERS
flags:
  retrieval.dense: true
"#;

    fn issues(yaml: &str) -> Vec<String> {
        parse_yaml(yaml)
            .unwrap_err()
            .issues
            .iter()
            .map(ToString::to_string)
            .collect()
    }

    #[test]
    fn parses_the_requirement_appendix_b_example() {
        let cfg = parse_yaml(APPENDIX_B).unwrap();
        assert_eq!(cfg.retrieval.profile, Profile::B5);
        assert_eq!(
            cfg.retrieval.semantic.external_processing,
            ExternalProcessing::EmbeddingsOnly
        );
        assert_eq!(cfg.budgets.t6.unwrap().tool_calls, Some(150));
        assert_eq!(cfg.scope.history.default_branch_depth, HistoryDepth::FULL);
    }

    #[test]
    fn empty_file_is_all_defaults() {
        assert_eq!(parse_yaml("").unwrap(), RepoConfig::default());
        assert_eq!(parse_yaml("version: 1\n").unwrap(), RepoConfig::default());
    }

    #[test]
    fn history_depth_accepts_a_number() {
        let cfg = parse_yaml("scope:\n  history:\n    default_branch_depth: 500\n").unwrap();
        assert_eq!(cfg.scope.history.default_branch_depth, HistoryDepth::Commits(500));
    }

    #[test]
    fn unknown_keys_are_errors() {
        let e = issues("retrieval:\n  profle: B2\n");
        assert!(e[0].contains("unknown field `profle`"), "{e:?}");
    }

    #[test]
    fn semantic_errors_are_all_reported() {
        let e = issues(
            "version: 2\nlanguages:\n  tier1: [cobol]\nbudgets:\n  T1: { tool_calls: 99 }\n\
             change:\n  autonomy: A2\nflags:\n  retrieval.locate_subagent: true\n  nope.flag: true\n\
             classification:\n  ignore: [\"a/[\"]\n",
        );
        let joined = e.join("\n");
        for needle in [
            "version: unsupported version 2",
            "languages.tier1[0]: `cobol` is not a Tier 1 language",
            "budgets.T1.tool_calls: 99 exceeds the contract maximum of 10",
            "change.autonomy: A2 needs `change.enabled: true`",
            "flags.retrieval.locate_subagent: this flag is Tenant-scoped",
            "flags.nope.flag: unknown feature flag",
            "classification.ignore[0]: invalid glob",
        ] {
            assert!(joined.contains(needle), "missing `{needle}` in:\n{joined}");
        }
    }

    #[test]
    fn classifier_applies_configured_then_builtin_rules() {
        let cfg = parse_yaml(APPENDIX_B).unwrap();
        let c = PathClassifier::new(&cfg).unwrap();
        assert_eq!(c.classify("src/main.rs"), (PathClass::Source, None));
        assert_eq!(c.classify("api/gen/client.ts").0, PathClass::Generated);
        assert_eq!(c.classify("tests/fixtures/large/blob.bin").0, PathClass::Ignored);
        let (class, why) = c.classify("services/a/.env.local");
        assert_eq!(class, PathClass::Sensitive);
        assert_eq!(why, Some("classification.sensitive[0] `**/.env*`"));
        let (class, why) = c.classify("web/node_modules/x/index.js");
        assert_eq!(class, PathClass::Vendored);
        assert_eq!(why, Some("built-in vendored rule `**/node_modules/**`"));
    }
}
