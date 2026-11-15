//! Typed feature-flag registry.
//!
//! Every frontier capability and every new retrieval layer ships behind a flag (implementation plan,
//! Section 5.7). Flags are declared once in [`REGISTRY`]. Values are set per tenant or per repository
//! through a [`FlagSet`]. Flags that change what goes into an index contribute to
//! [`FlagSet::index_canonical`], which the generation's configuration hash includes (BP-06), so an
//! index built with different flags never shares segments with one built without them.

use std::collections::BTreeMap;
use std::fmt;

/// Where a flag may be overridden.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FlagScope {
    /// Set once for the whole deployment.
    Global,
    /// May differ between tenants.
    Tenant,
    /// May differ between repositories.
    Repository,
}

/// The declaration of one flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagSpec {
    /// Dotted lowercase name, for example `lexical.sparse_ngrams`.
    pub name: &'static str,
    /// Build phase that owns the flag, for example `BP-09`.
    pub owner: &'static str,
    /// One sentence describing what the flag turns on.
    pub description: &'static str,
    /// Value when nothing overrides it. Frontier flags default to `false`.
    pub default: bool,
    /// The narrowest scope at which the flag may be overridden.
    pub scope: FlagScope,
    /// Whether the flag changes index contents and therefore the generation's configuration hash.
    pub affects_index: bool,
}

/// All flags known to this build, sorted by name.
///
/// Add a flag here in the phase that introduces the capability. The registry test checks that names
/// are valid, unique and sorted, and that every owner looks like a phase ID.
pub const REGISTRY: &[FlagSpec] = &[
    FlagSpec {
        name: "context.goal_pruning",
        owner: "BP-32",
        description: "Prune long tool results to the caller's stated goal (TOOL-065).",
        default: false,
        scope: FlagScope::Repository,
        affects_index: false,
    },
    FlagSpec {
        name: "lexical.sparse_ngrams",
        owner: "BP-09",
        description: "Use variable-length sparse n-grams instead of trigrams in the regex index (ING-092).",
        default: false,
        scope: FlagScope::Repository,
        affects_index: true,
    },
    FlagSpec {
        name: "retrieval.dense",
        owner: "BP-30",
        description: "Add dense retrieval and fusion to hybrid search (profile B3).",
        default: false,
        scope: FlagScope::Repository,
        affects_index: true,
    },
    FlagSpec {
        name: "retrieval.locate_subagent",
        owner: "BP-32",
        description: "Expose the `locate` retrieval subagent (RET-061, TOOL-067).",
        default: false,
        scope: FlagScope::Tenant,
        affects_index: false,
    },
    FlagSpec {
        name: "retrieval.personalized_ranking",
        owner: "BP-18",
        description: "Rank by Personalized PageRank from focus files and query matches (GRA-092).",
        default: true,
        scope: FlagScope::Repository,
        affects_index: false,
    },
    FlagSpec {
        name: "retrieval.rerank",
        owner: "BP-30",
        description: "Rerank fused candidates with a cross-encoder (profile B4).",
        default: false,
        scope: FlagScope::Repository,
        affects_index: false,
    },
];

/// Errors from flag lookups and overrides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlagError {
    /// The name is not in the registry.
    Unknown(String),
    /// The name does not follow the naming rule.
    InvalidName(String),
}

impl fmt::Display for FlagError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FlagError::Unknown(n) => write!(f, "unknown feature flag `{n}`"),
            FlagError::InvalidName(n) => write!(
                f,
                "invalid feature flag name `{n}`: use two or more dot-separated segments of a-z, 0-9 and _"
            ),
        }
    }
}

impl std::error::Error for FlagError {}

/// Checks the naming rule: two or more dot-separated segments, each starting with a lowercase letter
/// and containing only lowercase letters, digits and underscores.
pub fn validate_flag_name(name: &str) -> Result<(), FlagError> {
    let segments: Vec<&str> = name.split('.').collect();
    let ok = segments.len() >= 2
        && segments.iter().all(|s| {
            let mut chars = s.chars();
            matches!(chars.next(), Some(c) if c.is_ascii_lowercase())
                && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        });
    if ok {
        Ok(())
    } else {
        Err(FlagError::InvalidName(name.to_owned()))
    }
}

/// Looks up a flag declaration by name.
pub fn spec(name: &str) -> Result<&'static FlagSpec, FlagError> {
    validate_flag_name(name)?;
    REGISTRY
        .binary_search_by(|f| f.name.cmp(name))
        .map(|i| &REGISTRY[i])
        .map_err(|_| FlagError::Unknown(name.to_owned()))
}

/// A set of flag overrides on top of registry defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagSet {
    overrides: BTreeMap<&'static str, bool>,
}

impl FlagSet {
    /// A set with every flag at its default.
    pub fn new() -> Self {
        Self::default()
    }

    /// Overrides one flag.
    pub fn set(&mut self, name: &str, value: bool) -> Result<(), FlagError> {
        let spec = spec(name)?;
        if value == spec.default {
            self.overrides.remove(spec.name);
        } else {
            self.overrides.insert(spec.name, value);
        }
        Ok(())
    }

    /// The effective value of a flag.
    pub fn is_enabled(&self, name: &str) -> Result<bool, FlagError> {
        let spec = spec(name)?;
        Ok(self.overrides.get(spec.name).copied().unwrap_or(spec.default))
    }

    /// Canonical text of every flag that affects index contents, one `name=value` line per flag in
    /// registry order. It is identical for equal settings regardless of the order in which they were
    /// set, so it can be hashed into a configuration hash.
    pub fn index_canonical(&self) -> String {
        let mut out = String::new();
        for f in REGISTRY.iter().filter(|f| f.affects_index) {
            let v = self.overrides.get(f.name).copied().unwrap_or(f.default);
            out.push_str(f.name);
            out.push('=');
            out.push_str(if v { "1" } else { "0" });
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_valid_sorted_and_unique() {
        for f in REGISTRY {
            validate_flag_name(f.name).unwrap();
            assert!(
                f.owner.starts_with("BP-") && f.owner.len() == 5,
                "bad owner {}",
                f.owner
            );
            assert!(!f.description.is_empty());
        }
        for pair in REGISTRY.windows(2) {
            assert!(
                pair[0].name < pair[1].name,
                "registry not sorted or has duplicates at {}",
                pair[1].name
            );
        }
    }

    #[test]
    fn names_follow_the_rule() {
        for good in ["a.b", "lexical.sparse_ngrams", "x1.y_2.z"] {
            assert!(validate_flag_name(good).is_ok(), "{good}");
        }
        for bad in ["", "a", "A.b", "a..b", ".a", "a.", "1a.b", "a.b-c", "a.Ü"] {
            assert!(validate_flag_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn defaults_overrides_and_unknown_flags() {
        let mut s = FlagSet::new();
        assert!(!s.is_enabled("retrieval.dense").unwrap());
        s.set("retrieval.dense", true).unwrap();
        assert!(s.is_enabled("retrieval.dense").unwrap());
        s.set("retrieval.dense", false).unwrap();
        assert_eq!(
            s,
            FlagSet::new(),
            "setting a flag back to its default leaves no override"
        );
        assert_eq!(
            s.set("no.such_flag", true),
            Err(FlagError::Unknown("no.such_flag".into()))
        );
    }

    #[test]
    fn index_canonical_ignores_order_and_non_index_flags() {
        let mut a = FlagSet::new();
        a.set("retrieval.dense", true).unwrap();
        a.set("lexical.sparse_ngrams", true).unwrap();
        let mut b = FlagSet::new();
        b.set("lexical.sparse_ngrams", true).unwrap();
        b.set("retrieval.dense", true).unwrap();
        b.set("retrieval.rerank", true).unwrap();
        assert_eq!(a.index_canonical(), b.index_canonical());
        assert_eq!(
            a.index_canonical(),
            "lexical.sparse_ngrams=1\nretrieval.dense=1\n"
        );
    }

    #[test]
    fn index_canonical_is_deterministic() {
        cerag_testkit::assert_deterministic("index_canonical", || {
            let mut s = FlagSet::new();
            s.set("retrieval.dense", true).unwrap();
            s.index_canonical().into_bytes()
        });
    }
}
