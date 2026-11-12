//! Rule files: `rules/classify/{paths,headers,secrets}.yaml`, compiled once.
//!
//! The built-in files are embedded at build time so the binary and the repository agree. The hash of
//! their contents is part of every generation's extractor set, so a rule change produces new scan
//! segments rather than silently reusing old ones.

use crate::class;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::{Regex, RegexSet};
use serde::Deserialize;
use std::sync::OnceLock;

const PATHS: &str = include_str!("../../../rules/classify/paths.yaml");
const HEADERS: &str = include_str!("../../../rules/classify/headers.yaml");
const SECRETS: &str = include_str!("../../../rules/classify/secrets.yaml");

/// Where a path rule sits in the precedence order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// Known generator outputs.
    Generator,
    /// Path conventions.
    Convention,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathFile {
    version: u32,
    rules: Vec<PathRuleDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PathRuleDef {
    id: String,
    class: String,
    stage: Stage,
    globs: Vec<String>,
    #[serde(default)]
    case_insensitive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderFile {
    version: u32,
    #[serde(default)]
    skip_paths: Vec<String>,
    rules: Vec<HeaderRuleDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HeaderRuleDef {
    id: String,
    pattern: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretFile {
    version: u32,
    rules: Vec<SecretRuleDef>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SecretRuleDef {
    id: String,
    pattern: String,
    #[serde(default)]
    group: usize,
    #[serde(default)]
    min_entropy: Option<f64>,
    #[serde(default)]
    placeholder: Option<String>,
}

/// A compiled path rule.
#[derive(Debug, Clone)]
pub struct PathRule {
    /// Stable ID.
    pub id: String,
    /// Class bit.
    pub class: u32,
    /// Stage.
    pub stage: Stage,
}

/// A compiled header rule.
#[derive(Debug, Clone)]
pub struct HeaderRule {
    /// Stable ID.
    pub id: String,
    pub(crate) regex: Regex,
}

/// A compiled secret rule.
#[derive(Debug, Clone)]
pub struct SecretRule {
    /// Stable ID.
    pub id: String,
    pub(crate) regex: Regex,
    pub(crate) group: usize,
    pub(crate) min_entropy: Option<f64>,
    pub(crate) placeholder: Option<Regex>,
}

/// All compiled rules.
#[derive(Debug, Clone)]
pub struct Rules {
    pub(crate) path_rules: Vec<PathRule>,
    pub(crate) path_set: GlobSet,
    pub(crate) path_owner: Vec<usize>,
    pub(crate) headers: Vec<HeaderRule>,
    pub(crate) header_set: RegexSet,
    pub(crate) header_skip: GlobSet,
    pub(crate) secrets: Vec<SecretRule>,
    pub(crate) secret_set: RegexSet,
    hash: String,
}

/// A rule file failed to load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError(pub String);

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "classification rules: {}", self.0)
    }
}

impl std::error::Error for RuleError {}

/// Compiles a glob with Git semantics: `*` does not cross `/`.
pub(crate) fn git_glob(g: &str) -> Result<globset::Glob, globset::Error> {
    GlobBuilder::new(g)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
}

impl Rules {
    /// The built-in rules, compiled once.
    pub fn builtin() -> &'static Rules {
        static RULES: OnceLock<Rules> = OnceLock::new();
        RULES.get_or_init(|| Rules::from_yaml(PATHS, HEADERS, SECRETS).expect("built-in rules compile"))
    }

    /// Compiles rule files from their YAML text.
    pub fn from_yaml(paths_yaml: &str, headers_yaml: &str, secrets_yaml: &str) -> Result<Rules, RuleError> {
        let pf: PathFile =
            serde_norway::from_str(paths_yaml).map_err(|e| RuleError(format!("paths.yaml: {e}")))?;
        let hf: HeaderFile =
            serde_norway::from_str(headers_yaml).map_err(|e| RuleError(format!("headers.yaml: {e}")))?;
        let sf: SecretFile =
            serde_norway::from_str(secrets_yaml).map_err(|e| RuleError(format!("secrets.yaml: {e}")))?;
        for (name, v) in [
            ("paths.yaml", pf.version),
            ("headers.yaml", hf.version),
            ("secrets.yaml", sf.version),
        ] {
            if v != 1 {
                return Err(RuleError(format!("{name}: unsupported version {v}")));
            }
        }

        let mut ids = std::collections::BTreeSet::new();
        let mut unique = |id: &str| {
            if ids.insert(id.to_string()) {
                Ok(())
            } else {
                Err(RuleError(format!("duplicate rule ID `{id}`")))
            }
        };

        let mut path_rules = Vec::new();
        let mut b = GlobSetBuilder::new();
        let mut path_owner = Vec::new();
        for r in pf.rules {
            unique(&r.id)?;
            let bit = class::bit(&r.class)
                .ok_or_else(|| RuleError(format!("{}: unknown class `{}`", r.id, r.class)))?;
            for g in &r.globs {
                let glob = GlobBuilder::new(g)
                    .literal_separator(true)
                    .backslash_escape(true)
                    .case_insensitive(r.case_insensitive)
                    .build()
                    .map_err(|e| RuleError(format!("{}: {e}", r.id)))?;
                b.add(glob);
                path_owner.push(path_rules.len());
            }
            path_rules.push(PathRule {
                id: r.id,
                class: bit,
                stage: r.stage,
            });
        }
        let path_set = b.build().map_err(|e| RuleError(e.to_string()))?;

        let mut headers = Vec::new();
        for r in hf.rules {
            unique(&r.id)?;
            let regex = Regex::new(&r.pattern).map_err(|e| RuleError(format!("{}: {e}", r.id)))?;
            headers.push(HeaderRule { id: r.id, regex });
        }
        let header_set =
            RegexSet::new(headers.iter().map(|h| h.regex.as_str())).map_err(|e| RuleError(e.to_string()))?;
        let mut sb = GlobSetBuilder::new();
        for g in &hf.skip_paths {
            sb.add(git_glob(g).map_err(|e| RuleError(format!("headers.yaml skip_paths: {e}")))?);
        }
        let header_skip = sb.build().map_err(|e| RuleError(e.to_string()))?;

        let mut secrets = Vec::new();
        for r in sf.rules {
            unique(&r.id)?;
            let regex = Regex::new(&r.pattern).map_err(|e| RuleError(format!("{}: {e}", r.id)))?;
            if r.group >= regex.captures_len() {
                return Err(RuleError(format!("{}: group {} does not exist", r.id, r.group)));
            }
            let placeholder = r
                .placeholder
                .map(|p| Regex::new(&p).map_err(|e| RuleError(format!("{}: placeholder: {e}", r.id))))
                .transpose()?;
            secrets.push(SecretRule {
                id: r.id,
                regex,
                group: r.group,
                min_entropy: r.min_entropy,
                placeholder,
            });
        }
        let secret_set =
            RegexSet::new(secrets.iter().map(|s| s.regex.as_str())).map_err(|e| RuleError(e.to_string()))?;

        let mut h = blake3::Hasher::new_derive_key("cerag classify rules v1");
        for text in [paths_yaml, headers_yaml, secrets_yaml] {
            h.update(&(text.len() as u64).to_le_bytes());
            h.update(text.as_bytes());
        }
        let hash = h.finalize().to_hex()[..16].to_string();
        Ok(Rules {
            path_rules,
            path_set,
            path_owner,
            headers,
            header_set,
            header_skip,
            secrets,
            secret_set,
            hash,
        })
    }

    /// Hash of the rule files, for generation identity and scan-segment keys.
    pub fn hash(&self) -> &str {
        &self.hash
    }

    /// IDs of the secret rules.
    pub fn secret_rule_ids(&self) -> impl Iterator<Item = &str> {
        self.secrets.iter().map(|r| r.id.as_str())
    }

    /// Path rules matching `path`, as (rule, stage) in file order.
    pub(crate) fn path_matches(&self, path: &str) -> Vec<&PathRule> {
        let mut idx: Vec<usize> = self
            .path_set
            .matches(path)
            .into_iter()
            .map(|i| self.path_owner[i])
            .collect();
        idx.sort_unstable();
        idx.dedup();
        idx.into_iter().map(|i| &self.path_rules[i]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_rules_compile() {
        let r = Rules::builtin();
        assert!(r.path_rules.len() > 10 && !r.headers.is_empty() && r.secrets.len() > 10);
        assert_eq!(r.hash().len(), 16);
        let ids: Vec<&str> = r
            .path_matches("web/node_modules/x/index.min.js")
            .iter()
            .map(|p| p.id.as_str())
            .collect();
        assert_eq!(ids, ["generated.web-bundles", "vendored.directory"]);
        assert!(r.path_matches("src/vendor_api.rs").is_empty());
        assert!(r.path_matches("a/b.rs").is_empty(), "`*` must not cross `/`");
    }

    #[test]
    fn bad_rules_are_rejected() {
        let h = "version: 1\nrules: []\n";
        let bad_class = "version: 1\nrules:\n  - {id: x, class: nope, stage: convention, globs: ['*']}\n";
        assert!(
            Rules::from_yaml(bad_class, h, h)
                .unwrap_err()
                .0
                .contains("unknown class")
        );
        let dup = "version: 1\nrules:\n  - {id: x, pattern: a}\n  - {id: x, pattern: b}\n";
        assert!(Rules::from_yaml(h, dup, h).unwrap_err().0.contains("duplicate"));
        let bad_group = "version: 1\nrules:\n  - {id: s, pattern: a, group: 2}\n";
        assert!(Rules::from_yaml(h, h, bad_group).unwrap_err().0.contains("group"));
        assert!(Rules::from_yaml("version: 2\nrules: []\n", h, h).is_err());
    }
}
