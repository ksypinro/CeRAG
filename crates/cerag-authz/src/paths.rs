//! Path-level permissions inside a repository (SEC-025, BP-55).
//!
//! Some code hosts and the systems mirrored beside them restrict reading below the repository: a
//! directory only a security team reads, a configuration file only its owners read. CERAG mirrors such
//! rules per repository and serves each caller from an index built only from the paths they may read
//! (an *audience*), so content they may not read is never in what is searched, ranked, linked or
//! summarised for them: nothing is filtered after the fact.
//!
//! **Rules.** Each rule names a path, either a directory (`secret/`, or `secret/**`) or one file
//! (`config/prod.yaml`), and the logins on the repository's host that may read below it; `*` means
//! every reader of the repository. A path is governed by its most specific rule, the longest pattern
//! that matches it, so a nested rule can open (or close) part of a restricted directory. A path no rule
//! matches is governed by the repository's own permission.
//!
//! **Audiences.** A caller may read the paths whose governing rule lists them (or `*`, or no rule).
//! Callers allowed the same rules share an audience; the key of an audience hashes the rules and the
//! allowed set, so a change of rules gives new keys and no caller is served from an index built under
//! the old rules. A caller allowed every rule needs no audience: they read the repository's own index.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Every reader of the repository.
pub const EVERYONE: &str = "*";

/// The catalogue ref of an audience's index.
pub fn audience_ref(key: &str) -> String {
    format!("audience/{key}")
}

/// One rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRule {
    /// A directory (`secret/`, `secret/**`) or one file (`config/prod.yaml`), relative to the root.
    pub path: String,
    /// Logins on the repository's host that may read it; [`EVERYONE`] for every reader.
    pub readers: BTreeSet<String>,
}

/// A repository's rules, as mirrored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathRules {
    /// Catalogue name.
    pub repo: String,
    /// The rules, in any order: the most specific match governs.
    pub rules: Vec<PathRule>,
    /// Where they came from (a file, a system), for the audit trail.
    #[serde(default)]
    pub source: String,
    /// When they were last read (Unix seconds).
    #[serde(default)]
    pub synced_at: u64,
}

/// Why a set of rules is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuleError(pub String);

impl std::fmt::Display for RuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for RuleError {}

/// A rule's pattern, normalised.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pattern {
    /// Everything below this directory (with its trailing `/`).
    Dir(String),
    /// Exactly this file.
    File(String),
}

impl Pattern {
    fn parse(p: &str) -> Result<Self, RuleError> {
        let t = p.trim();
        let t = t.strip_prefix("./").unwrap_or(t).trim_start_matches('/');
        let (body, dir) = if let Some(b) = t.strip_suffix("/**") {
            (b, true)
        } else if let Some(b) = t.strip_suffix('/') {
            (b, true)
        } else {
            (t, false)
        };
        if body.is_empty() {
            return Err(RuleError(format!(
                "`{p}`: a rule names a directory or a file, not the whole repository (that is the repository's own permission)"
            )));
        }
        if body.contains('*') || body.contains('?') || body.contains('[') {
            return Err(RuleError(format!(
                "`{p}`: only a directory (`dir/` or `dir/**`) or one file may be named; other wildcards are not supported"
            )));
        }
        if body.split('/').any(|s| s.is_empty() || s == "." || s == "..") || body.contains('\\') {
            return Err(RuleError(format!("`{p}`: not a normalised relative path")));
        }
        Ok(if dir {
            Pattern::Dir(format!("{body}/"))
        } else {
            Pattern::File(body.to_string())
        })
    }

    /// The length of the match, when `path` is governed by this pattern.
    fn matches(&self, path: &str) -> Option<usize> {
        match self {
            Pattern::Dir(d) => path.starts_with(d.as_str()).then_some(d.len()),
            // A file rule also covers the path as a directory (a submodule or a renamed directory).
            Pattern::File(f) => (path == f
                || (path.len() > f.len()
                    && path.starts_with(f.as_str())
                    && path.as_bytes()[f.len()] == b'/'))
                .then_some(f.len() + 1),
        }
    }
}

impl PathRules {
    /// Checks and normalises: patterns as above, readers lower-cased and non-empty, no pattern twice.
    pub fn validated(mut self) -> Result<Self, RuleError> {
        let mut seen = BTreeSet::new();
        for r in &mut self.rules {
            let p = Pattern::parse(&r.path)?;
            r.path = match &p {
                Pattern::Dir(d) => d.clone(),
                Pattern::File(f) => f.clone(),
            };
            if !seen.insert(r.path.clone()) {
                return Err(RuleError(format!("`{}` is named by two rules", r.path)));
            }
            r.readers = r
                .readers
                .iter()
                .map(|l| l.trim().to_ascii_lowercase())
                .filter(|l| !l.is_empty())
                .collect();
            if r.readers.is_empty() {
                return Err(RuleError(format!(
                    "`{}` lists no readers; name at least one login, or `*` for every reader",
                    r.path
                )));
            }
        }
        self.rules.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(self)
    }

    /// Parses a JSON document (`{"repo": …, "rules": [{"path": …, "readers": […]}]}`) and validates it.
    pub fn parse(text: &str) -> Result<Self, RuleError> {
        let r: PathRules =
            serde_json::from_str(text).map_err(|e| RuleError(format!("not a path rules document: {e}")))?;
        r.validated()
    }

    /// A hash of the rules (not of where they came from or when): changes whenever any rule does.
    pub fn version(&self) -> String {
        let mut h = blake3::Hasher::new_derive_key("cerag path rules v1");
        h.update(self.repo.as_bytes());
        for r in &self.rules {
            h.update(&[0]);
            h.update(r.path.as_bytes());
            for l in &r.readers {
                h.update(&[1]);
                h.update(l.as_bytes());
            }
        }
        h.finalize().to_hex()[..16].to_string()
    }

    /// The index of the rule governing `path`, if any: the longest matching pattern.
    pub fn governing(&self, path: &str) -> Option<usize> {
        let mut best: Option<(usize, usize)> = None;
        for (i, r) in self.rules.iter().enumerate() {
            let Ok(p) = Pattern::parse(&r.path) else {
                continue;
            };
            if let Some(len) = p.matches(path)
                && best.is_none_or(|(l, _)| len > l)
            {
                best = Some((len, i));
            }
        }
        best.map(|(_, i)| i)
    }

    /// The rules a reader with this host login may read (`None`: a caller with no login on the host,
    /// such as a service, reads only rules open to [`EVERYONE`]).
    pub fn allowed(&self, login: Option<&str>) -> BTreeSet<usize> {
        let login = login.map(str::to_ascii_lowercase);
        self.rules
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                r.readers.contains(EVERYONE) || login.as_ref().is_some_and(|l| r.readers.contains(l))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// The audience of a caller allowed `allowed`; `None` when every rule is allowed.
    pub fn audience_of(self: &Arc<Self>, allowed: BTreeSet<usize>) -> Option<Audience> {
        if allowed.len() == self.rules.len() {
            return None;
        }
        let mut h = blake3::Hasher::new_derive_key("cerag path audience v1");
        h.update(self.version().as_bytes());
        for i in &allowed {
            h.update(&(*i as u64).to_le_bytes());
        }
        Some(Audience {
            key: h.finalize().to_hex()[..16].to_string(),
            allowed: Arc::new(allowed),
            rules: self.clone(),
        })
    }

    /// The audience of a reader with this login.
    pub fn audience(self: &Arc<Self>, login: Option<&str>) -> Option<Audience> {
        self.audience_of(self.allowed(login))
    }

    /// Every audience that some caller can have, given the repository's readers: one per distinct
    /// allowed set among the readers, and the one of a caller listed nowhere (`*` rules only). These are
    /// the indexes to build; a caller whose audience has no index is refused (fail closed).
    pub fn audiences<'a>(self: &Arc<Self>, readers: impl IntoIterator<Item = &'a str>) -> Vec<Audience> {
        let mut out: BTreeMap<String, Audience> = BTreeMap::new();
        let named: BTreeSet<String> = self
            .rules
            .iter()
            .flat_map(|r| r.readers.iter().cloned())
            .filter(|l| l != EVERYONE)
            .chain(readers.into_iter().map(str::to_ascii_lowercase))
            .collect();
        for a in named
            .iter()
            .map(|l| self.audience(Some(l)))
            .chain([self.audience(None)])
            .flatten()
        {
            out.entry(a.key.clone()).or_insert(a);
        }
        out.into_values().collect()
    }
}

/// The paths one caller may read in one repository.
#[derive(Debug, Clone)]
pub struct Audience {
    /// Hash of the rules and the allowed set; names the audience's index (`audience/<key>`).
    pub key: String,
    /// The allowed rules, by index.
    pub allowed: Arc<BTreeSet<usize>>,
    /// The rules.
    pub rules: Arc<PathRules>,
}

impl PartialEq for Audience {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Audience {}

impl Audience {
    /// Whether `path` (repository-relative) may be read.
    pub fn allows(&self, path: &str) -> bool {
        match self.rules.governing(path) {
            None => true,
            Some(i) => self.allowed.contains(&i),
        }
    }

    /// The catalogue ref of this audience's index.
    pub fn ref_name(&self) -> String {
        audience_ref(&self.key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Arc<PathRules> {
        let doc = r#"{"repo": "github.com/acme/mono", "rules": [
            {"path": "secret/", "readers": ["Lead"]},
            {"path": "team/**", "readers": ["dev", "lead"]},
            {"path": "team/open/", "readers": ["*"]},
            {"path": "config/prod.yaml", "readers": ["octo"]}
        ]}"#;
        Arc::new(PathRules::parse(doc).unwrap())
    }

    #[test]
    fn the_most_specific_rule_governs() {
        let r = rules();
        let lead = r.audience(Some("lead")).unwrap();
        let dev = r.audience(Some("DEV")).unwrap();
        let member = r.audience(Some("member")).unwrap();
        assert!(r.audience(Some("nobody-special")).is_some());
        for (a, path, ok) in [
            (&lead, "secret/key.py", true),
            (&lead, "config/prod.yaml", false),
            (&dev, "secret/key.py", false),
            (&dev, "team/plan.py", true),
            (&member, "team/plan.py", false),
            (&member, "team/open/readme.md", true),
            (&member, "public/a.py", true),
            (&member, "secretive.py", true),
            (&member, "config/prod.yaml", false),
            (&member, "config/prod.yaml.bak", true),
        ] {
            assert_eq!(a.allows(path), ok, "{path} for {}", a.key);
        }
        assert_ne!(lead.key, dev.key);
    }

    #[test]
    fn audiences_are_shared_and_change_with_the_rules() {
        let r = rules();
        let all = r.audiences(["member", "stranger", "dev", "lead", "octo"]);
        // member and stranger and nobody share one; dev, lead and octo each have their own.
        assert_eq!(all.len(), 4);
        assert_eq!(r.audience(Some("member")), r.audience(None));
        let mut changed = (*r).clone();
        changed.rules[0].readers.insert("member".into());
        let changed = Arc::new(changed.validated().unwrap());
        assert_ne!(
            changed.audience(Some("dev")).unwrap().key,
            r.audience(Some("dev")).unwrap().key,
            "a change of rules changes every key"
        );
        // A reader allowed every rule needs no audience.
        let mut open = (*r).clone();
        for rule in &mut open.rules {
            rule.readers.insert("boss".into());
        }
        assert!(Arc::new(open).audience(Some("boss")).is_none());
    }

    #[test]
    fn bad_rules_are_refused() {
        for bad in [
            r#"{"repo": "r", "rules": [{"path": "/", "readers": ["a"]}]}"#,
            r#"{"repo": "r", "rules": [{"path": "src/*.py", "readers": ["a"]}]}"#,
            r#"{"repo": "r", "rules": [{"path": "../x/", "readers": ["a"]}]}"#,
            r#"{"repo": "r", "rules": [{"path": "x/", "readers": []}]}"#,
            r#"{"repo": "r", "rules": [{"path": "x/", "readers": ["a"]}, {"path": "x/**", "readers": ["b"]}]}"#,
        ] {
            assert!(PathRules::parse(bad).is_err(), "{bad}");
        }
    }
}
