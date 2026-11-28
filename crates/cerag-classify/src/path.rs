//! Path classification and the decision procedure (ING-010, ING-012).
//!
//! Precedence, highest first:
//!
//! 0. limits (path depth and length), `.cerag.yaml` `classification.ignore`, `.ceragignore`
//! 1. `.cerag.yaml` `classification.{sensitive,generated,vendored}`
//! 2. `.gitattributes` (`linguist-generated`, `linguist-vendored`, `linguist-documentation`, `binary`),
//!    which can also *unset* a class so later stages cannot set it
//! 3. header markers in the first 2 KiB
//! 4. known generator outputs (`rules/classify/paths.yaml`, stage `generator`)
//! 5. path conventions (stage `convention`)
//! 6. content heuristics (binary, minified, size, secrets, Unicode)
//!
//! Every class is decided by its highest-precedence candidate, and the rule that decided it is kept so
//! `cerag explain file` can say why (ING-012).

use crate::class::{self, ClassSet};
use crate::rules::{Rules, Stage, git_glob};
use crate::scan::{Limits, ScanResult};
use cerag_core::config::RepoConfig;
use globset::{GlobSet, GlobSetBuilder};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Serialize};

/// Repository inputs that affect classification, read from the commit being indexed.
#[derive(Debug, Clone, Default)]
pub struct RepoInputs {
    /// `.cerag.yaml`, already validated.
    pub config: RepoConfig,
    /// `.ceragignore` text, if present.
    pub ceragignore: Option<String>,
    /// Every `.gitattributes` file as (directory prefix with a trailing `/`, or empty for the root; text).
    pub gitattributes: Vec<(String, String)>,
}

/// A vote for or against one class bit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// The bit.
    pub bit: u32,
    /// Precedence rank; lower wins.
    pub rank: u8,
    /// The rule, as shown to users.
    pub rule: String,
    /// Set (true) or unset (false).
    pub value: bool,
}

/// The outcome for one file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    /// Classes and flags.
    pub classes: ClassSet,
    /// (class name, rule) for every set bit, in display order.
    pub reasons: Vec<(String, String)>,
}

/// Decides each bit by its highest-precedence candidate.
pub fn decide(cands: &[Candidate]) -> Decision {
    let mut d = Decision::default();
    for &(bit, name) in class::NAMES {
        let winner = cands.iter().filter(|c| c.bit == bit).min_by_key(|c| c.rank);
        if let Some(c) = winner
            && c.value
        {
            d.classes.0 |= bit;
            d.reasons.push((name.to_string(), c.rule.clone()));
        }
    }
    d
}

struct AttrLine {
    glob: usize,
    label: String,
    sets: Vec<(u32, Option<bool>)>,
}

/// Classifies paths for one repository at one commit.
pub struct PathClassifier {
    rules: &'static Rules,
    config: Vec<(u32, String, GlobSet, Vec<String>)>,
    ceragignore: Option<Gitignore>,
    attr_globs: GlobSet,
    attr_lines: Vec<AttrLine>,
    limits: Limits,
}

impl std::fmt::Debug for PathClassifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PathClassifier")
            .field("rules", &self.rules.hash())
            .finish()
    }
}

/// Classification inputs were invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputError(pub String);

impl std::fmt::Display for InputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InputError {}

const MAX_DEPTH: usize = 64;
const MAX_PATH_BYTES: usize = 4096;

impl PathClassifier {
    /// Builds a classifier with the built-in rules and default limits.
    pub fn new(inputs: &RepoInputs) -> Result<Self, InputError> {
        Self::with(Rules::builtin(), inputs, Limits::default())
    }

    /// Builds a classifier with explicit rules and limits.
    pub fn with(rules: &'static Rules, inputs: &RepoInputs, limits: Limits) -> Result<Self, InputError> {
        let cl = &inputs.config.classification;
        let mut config = Vec::new();
        for (bit, key, globs) in [
            (class::IGNORED, "classification.ignore", &cl.ignore),
            (class::SENSITIVE, "classification.sensitive", &cl.sensitive),
            (class::GENERATED, "classification.generated", &cl.generated),
            (class::VENDORED, "classification.vendored", &cl.vendored),
        ] {
            let mut b = GlobSetBuilder::new();
            let mut labels = Vec::new();
            for (i, g) in globs.iter().enumerate() {
                b.add(git_glob(g).map_err(|e| InputError(format!("{key}[{i}]: {e}")))?);
                labels.push(format!("{key}[{i}] `{g}`"));
            }
            config.push((
                bit,
                key.to_string(),
                b.build().map_err(|e| InputError(e.to_string()))?,
                labels,
            ));
        }

        let ceragignore = match &inputs.ceragignore {
            None => None,
            Some(text) => {
                let mut b = GitignoreBuilder::new("");
                for line in text.lines() {
                    b.add_line(None, line)
                        .map_err(|e| InputError(format!(".ceragignore: {e}")))?;
                }
                Some(b.build().map_err(|e| InputError(format!(".ceragignore: {e}")))?)
            }
        };

        // Shallow files first, so deeper `.gitattributes` lines come later and win.
        let mut attrs = inputs.gitattributes.clone();
        attrs.sort_by_key(|(dir, _)| (dir.matches('/').count(), dir.clone()));
        let mut gb = GlobSetBuilder::new();
        let mut attr_lines = Vec::new();
        for (dir, text) in &attrs {
            for (n, raw) in text.lines().enumerate() {
                let line = raw.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let mut parts = line.split_whitespace();
                let Some(pattern) = parts.next() else { continue };
                let sets: Vec<(u32, Option<bool>)> = parts.filter_map(parse_attr).collect();
                if sets.is_empty() || pattern.starts_with('!') {
                    continue;
                }
                let glob = attr_glob(dir, pattern);
                let Ok(g) = git_glob(&glob) else { continue }; // Git ignores malformed lines too
                gb.add(g);
                attr_lines.push(AttrLine {
                    glob: attr_lines.len(),
                    label: format!("{dir}.gitattributes:{} `{line}`", n + 1),
                    sets,
                });
            }
        }
        let attr_globs = gb.build().map_err(|e| InputError(e.to_string()))?;
        Ok(Self {
            rules,
            config,
            ceragignore,
            attr_globs,
            attr_lines,
            limits,
        })
    }

    /// The limits in force.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The rules in force.
    pub fn rules(&self) -> &'static Rules {
        self.rules
    }

    /// Candidates from the path alone (ranks 0, 1, 2, 4, 5).
    pub fn path_candidates(&self, path: &str) -> Vec<Candidate> {
        let mut out = Vec::new();
        // Only a clean repository-relative path reaches the matchers: the gitignore matcher asserts that
        // paths have no root, and `..` or empty components have no meaning in a repository (fuzzing found
        // a rooted path panicking there).
        if let Some(why) = invalid_path(path) {
            out.push(Candidate {
                bit: class::IGNORED,
                rank: 0,
                rule: format!("limit.path-invalid ({why})"),
                value: true,
            });
            return out;
        }
        let mut push = |bit, rank, rule: String, value| {
            out.push(Candidate {
                bit,
                rank,
                rule,
                value,
            })
        };
        let depth = path.matches('/').count() + 1;
        if depth > MAX_DEPTH {
            push(
                class::IGNORED,
                0,
                format!("limit.path-depth ({depth} > {MAX_DEPTH})"),
                true,
            );
        }
        if path.len() > MAX_PATH_BYTES {
            push(
                class::IGNORED,
                0,
                format!("limit.path-length ({} > {MAX_PATH_BYTES} bytes)", path.len()),
                true,
            );
        }
        for (bit, _, set, labels) in &self.config {
            if let Some(&i) = set.matches(path).first() {
                let rank = if *bit == class::IGNORED { 0 } else { 1 };
                push(*bit, rank, labels[i].clone(), true);
            }
        }
        if let Some(gi) = &self.ceragignore {
            let m = gi.matched_path_or_any_parents(path, false);
            if m.is_ignore() {
                let pat = m.inner().map(|g| g.original().to_string()).unwrap_or_default();
                push(class::IGNORED, 0, format!(".ceragignore `{pat}`"), true);
            }
        }
        // Last matching line wins for each attribute.
        let mut attr: std::collections::BTreeMap<u32, (Option<bool>, &str)> =
            std::collections::BTreeMap::new();
        for i in self.attr_globs.matches(path) {
            let line = &self.attr_lines[i];
            debug_assert_eq!(line.glob, i);
            for &(bit, v) in &line.sets {
                attr.insert(bit, (v, &line.label));
            }
        }
        for (bit, (v, label)) in attr {
            if let Some(v) = v {
                push(bit, 2, label.to_string(), v);
            }
        }
        for r in self.rules.path_matches(path) {
            let rank = match r.stage {
                Stage::Generator => 4,
                Stage::Convention => 5,
            };
            push(r.class, rank, r.id.clone(), true);
        }
        out
    }

    /// Whether the file's content should be read: not for ignored, sensitive or binary paths, Git LFS
    /// pointers handled separately, or blobs over the hard cap.
    pub fn wants_content(&self, cands: &[Candidate], size: u64) -> bool {
        let d = decide(cands);
        !d.classes.any(class::IGNORED | class::SENSITIVE | class::BINARY) && size <= self.limits.hard_cap
    }

    /// Classifies a file from its path, its size and, when it was read, its scan.
    pub fn classify(&self, path: &str, size: u64, scan: Option<&ScanResult>) -> Decision {
        let mut cands = self.path_candidates(path);
        // An ignored file is not indexed at all; other classes would only be noise.
        let path_only = decide(&cands);
        if path_only.classes.has(class::IGNORED) {
            return Decision {
                classes: ClassSet(class::IGNORED),
                reasons: path_only
                    .reasons
                    .into_iter()
                    .filter(|(c, _)| c == "ignored")
                    .collect(),
            };
        }
        let read = self.wants_content(&cands, size);
        if size > self.limits.source_cap {
            cands.push(Candidate {
                bit: class::OVERSIZE,
                rank: 6,
                rule: format!("limit.size ({size} > {} bytes)", self.limits.source_cap),
                value: true,
            });
        }
        if read {
            match scan {
                Some(s) => {
                    let skip_headers = self.rules.header_skip.is_match(path);
                    cands.extend(
                        scan_candidates(s, &self.limits)
                            .into_iter()
                            .filter(|c| !(skip_headers && c.rank == 3)),
                    );
                }
                None => cands.push(Candidate {
                    bit: class::UNSCANNED,
                    rank: 6,
                    rule: "scan.missing".into(),
                    value: true,
                }),
            }
        } else if size > self.limits.hard_cap
            && !decide(&cands)
                .classes
                .any(class::IGNORED | class::SENSITIVE | class::BINARY)
        {
            cands.push(Candidate {
                bit: class::UNSCANNED,
                rank: 6,
                rule: format!(
                    "limit.hard-cap ({size} > {} bytes, not read)",
                    self.limits.hard_cap
                ),
                value: true,
            });
        }
        decide(&cands)
    }
}

/// Candidates from a scan (ranks 3 and 6).
pub fn scan_candidates(s: &ScanResult, limits: &Limits) -> Vec<Candidate> {
    let mut out = Vec::new();
    let mut push = |bit, rank, rule: String| {
        out.push(Candidate {
            bit,
            rank,
            rule,
            value: true,
        })
    };
    if s.encoding == crate::scan::Encoding::Binary {
        push(
            class::BINARY,
            6,
            "content.binary (NUL bytes or undecodable)".into(),
        );
    }
    if let Some(h) = &s.generated_header {
        push(class::GENERATED, 3, h.clone());
    }
    if s.minified {
        push(class::GENERATED, 6, "heuristic.minified".into());
        push(
            class::MINIFIED,
            6,
            format!(
                "heuristic.minified (average line {} chars, longest {})",
                s.avg_line_len, s.max_line_len
            ),
        );
    }
    if !s.complete {
        push(
            class::UNSCANNED,
            6,
            format!(
                "scan.incomplete ({})",
                s.incomplete_reason.as_deref().unwrap_or("unknown")
            ),
        );
    }
    if !s.secrets.is_empty() {
        push(
            class::HAS_SECRETS,
            6,
            format!("secrets ({} findings)", s.secrets.len()),
        );
    }
    if s.unicode_total > 0 {
        push(
            class::UNICODE_HAZARD,
            6,
            format!("unicode ({} flagged characters or identifiers)", s.unicode_total),
        );
    }
    if s.suspected_injection {
        push(
            class::SUSPECTED_INJECTION,
            6,
            "injection.instruction-override".into(),
        );
    }
    if s.max_line_len as usize > limits.long_line {
        push(
            class::LONG_LINES,
            6,
            format!(
                "limit.line-length ({} > {} chars)",
                s.max_line_len, limits.long_line
            ),
        );
    }
    out
}

fn parse_attr(a: &str) -> Option<(u32, Option<bool>)> {
    let (neg, unset, body) = match a.as_bytes().first() {
        Some(b'-') => (true, false, &a[1..]),
        Some(b'!') => (false, true, &a[1..]),
        _ => (false, false, a),
    };
    let (key, val) = match body.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (body, None),
    };
    let bit = match key {
        "linguist-generated" => class::GENERATED,
        "linguist-vendored" => class::VENDORED,
        "linguist-documentation" => class::DOCS,
        "binary" => class::BINARY,
        _ => return None,
    };
    let value = if unset {
        None
    } else if neg {
        Some(false)
    } else {
        match val.map(str::to_ascii_lowercase).as_deref() {
            None | Some("true") | Some("1") | Some("set") => Some(true),
            Some("false") | Some("0") => Some(false),
            Some(_) => Some(true),
        }
    };
    Some((bit, value))
}

/// Converts a `.gitattributes` pattern in `dir` to a glob. A pattern without `/` matches a name at any
/// depth below `dir`; one with `/` is anchored to `dir`. A trailing `/**` matches everything inside.
fn attr_glob(dir: &str, pattern: &str) -> String {
    let anchored = pattern.trim_end_matches('/').contains('/');
    let p = pattern.trim_start_matches('/');
    if anchored {
        format!("{dir}{p}")
    } else {
        format!("{dir}**/{p}")
    }
}

/// Why `path` is not a clean repository-relative path, if it is not: empty, rooted, containing NUL, or
/// with an empty, `.` or `..` component.
pub fn invalid_path(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("empty");
    }
    if path.starts_with('/') {
        return Some("absolute");
    }
    if path.contains('\0') {
        return Some("contains NUL");
    }
    for part in path.split('/') {
        match part {
            "" => return Some("empty component"),
            "." | ".." => return Some("dot component"),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inputs(attrs: &[(&str, &str)], ignore: Option<&str>, yaml: &str) -> RepoInputs {
        RepoInputs {
            config: cerag_core::config::parse_yaml(yaml).unwrap(),
            ceragignore: ignore.map(String::from),
            gitattributes: attrs
                .iter()
                .map(|(d, t)| (d.to_string(), t.to_string()))
                .collect(),
        }
    }

    #[test]
    fn precedence_and_reasons() {
        let pc = PathClassifier::new(&inputs(
            &[
                (
                    "",
                    "*.pb.go -linguist-generated\napi/** linguist-generated\nsub/* linguist-vendored\n",
                ),
                ("sub/", "x.go -linguist-vendored\n"),
            ],
            Some("big/\n*.tmp\n"),
            "classification:\n  sensitive: [\"deploy/keys/**\"]\n",
        ))
        .unwrap();
        let c = |p: &str| pc.classify(p, 10, None);

        // Attributes unset the generator rule.
        assert!(!c("x/y.pb.go").classes.has(class::GENERATED));
        let api = c("api/client.go");
        assert!(api.classes.has(class::GENERATED));
        let why =
            |d: &Decision, class: &str| d.reasons.iter().find(|(c, _)| c == class).map(|(_, r)| r.clone());
        assert_eq!(
            why(&api, "generated").as_deref(),
            Some(".gitattributes:2 `api/** linguist-generated`")
        );
        // A deeper file overrides a shallower one.
        assert!(c("sub/y.go").classes.has(class::VENDORED));
        assert!(!c("sub/x.go").classes.has(class::VENDORED));
        // Ignore wins and stops content reading.
        let big = c("big/data.csv");
        assert!(big.classes.has(class::IGNORED));
        assert_eq!(why(&big, "ignored").as_deref(), Some(".ceragignore `big/`"));
        assert!(c("a/b/c.tmp").classes.has(class::IGNORED));
        assert!(c("deploy/keys/k.txt").classes.has(class::SENSITIVE));
        // Unread files are flagged unscanned rather than treated as clean.
        assert!(c("src/main.rs").classes.has(class::UNSCANNED));
        // Path depth limit.
        let deep = vec!["d"; 70].join("/");
        assert!(c(&deep).classes.has(class::IGNORED));
    }

    #[test]
    fn non_exclusive_classes() {
        let pc = PathClassifier::new(&RepoInputs::default()).unwrap();
        let cands = pc.path_candidates("pkg/tests/fixtures/node_modules/a.min.js");
        let d = decide(&cands);
        assert!(
            d.classes.has(class::TEST | class::VENDORED | class::GENERATED),
            "{:?}",
            d.reasons
        );
        assert!(!pc.wants_content(&pc.path_candidates("img/logo.png"), 10));
        assert!(!pc.wants_content(&pc.path_candidates(".env"), 10));
        assert!(pc.wants_content(&pc.path_candidates("src/lib.rs"), 10));
        assert!(!pc.wants_content(&pc.path_candidates("src/lib.rs"), 1 << 40));
    }
}
