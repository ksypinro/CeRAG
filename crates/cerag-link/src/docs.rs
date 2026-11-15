//! `DOCUMENTS` edges and configuration-key uses (ING-033, ING-032, BP-17).
//!
//! **Documentation.** Each Markdown file links to what its links and code spans name; the evidence is
//! the link's line (its section is recorded in the file's summary):
//! - a link to a path in the repository, relative to the document or to the root: `resolved`, rule
//!   `doc_link` (anchors and queries are dropped; external URLs are skipped);
//! - a code span naming a path: `resolved`, rule `doc_mention`;
//! - a code span naming a symbol by qualified name (`Store.save`, `geo::Circle`): `resolved` when one
//!   symbol has that name, `candidate` for two or three;
//! - a code span with a bare name that looks like code (`parse_config`, `HttpServer`): `candidate`
//!   for one to three symbols.
//!
//! **Configuration.** A key-like string literal, or an environment read such as `process.env.NAME`,
//! that equals a configuration key (ING-032) is a use of that key by its enclosing symbol.

use crate::model::{EdgeKind, Rule, Tier};
use crate::summary::FileSummary;
use crate::table::EdgeRow;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A use of a configuration key by code (a `CONFIGURES` relation, key to code).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigUse {
    /// The key, as in [`cerag_projects::ConfigKey::key`].
    pub key: String,
    /// The node that uses it: the enclosing symbol, or the file.
    pub node: u32,
    /// File of the use.
    pub file: u32,
    /// Line of the use.
    pub line: u32,
}

/// Most `DOCUMENTS` edges from one document.
const MAX_PER_DOC: usize = 500;

fn is_doc(f: &FileSummary) -> bool {
    f.language == "markdown"
}

fn join(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

fn looks_like_code(name: &str) -> bool {
    let first_upper = name.chars().next().is_some_and(|c| c.is_ascii_uppercase());
    let has_lower = name.chars().any(|c| c.is_ascii_lowercase());
    name.len() >= 4
        && (name.contains('_') && has_lower
            || name.chars().skip(1).any(|c| c.is_ascii_uppercase()) && has_lower
            || first_upper && has_lower)
}

/// Derives `DOCUMENTS` edges and configuration-key uses.
pub(crate) fn derive(files: &[FileSummary], config_keys: &HashSet<&str>) -> (Vec<EdgeRow>, Vec<ConfigUse>) {
    let nf = files.len() as u32;
    let mut offset = Vec::with_capacity(files.len());
    let mut next = nf;
    for f in files {
        offset.push(next);
        next += f.syms.len() as u32;
    }
    let by_path: HashMap<&str, u32> = files
        .iter()
        .enumerate()
        .map(|(i, f)| (f.path.as_str(), i as u32))
        .collect();
    // Code symbols by qualified name (separators normalised to `.`) and by name.
    let mut by_q: HashMap<String, Vec<u32>> = HashMap::new();
    let mut by_n: HashMap<&str, Vec<u32>> = HashMap::new();
    let any_docs = files.iter().any(|f| is_doc(f) && !f.doc_refs.is_empty());
    if any_docs {
        for (fi, f) in files.iter().enumerate() {
            if is_doc(f) {
                continue;
            }
            for (j, s) in f.syms.iter().enumerate() {
                let n = offset[fi] + j as u32;
                by_q.entry(s.qualified.replace("::", ".").replace('#', "."))
                    .or_default()
                    .push(n);
                by_n.entry(s.name.as_str()).or_default().push(n);
            }
        }
    }
    let mut edges: Vec<EdgeRow> = Vec::new();
    let mut uses: Vec<ConfigUse> = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        let fi = fi as u32;
        let dir = f.path.rfind('/').map(|i| &f.path[..i]).unwrap_or("");
        if is_doc(f) {
            let mut best: HashMap<(u32, u32), EdgeRow> = HashMap::new();
            for r in &f.doc_refs {
                if best.len() >= MAX_PER_DOC {
                    break;
                }
                let src = fi;
                let row = |dst: u32, tier: Tier, rule: Rule| -> EdgeRow {
                    (
                        src,
                        dst,
                        EdgeKind::Documents,
                        tier,
                        fi,
                        r.at.range.start,
                        r.at.range.end,
                        r.at.line,
                        rule,
                    )
                };
                let path_target = |t: &str| -> Option<u32> {
                    let t = t.split(['#', '?']).next().unwrap_or(t);
                    let t = t.split(':').next().unwrap_or(t).trim_start_matches("./");
                    if t.is_empty() {
                        return None;
                    }
                    let cands = [
                        t.strip_prefix('/').map(String::from),
                        join(dir, t),
                        Some(t.to_string()),
                    ];
                    cands
                        .into_iter()
                        .flatten()
                        .find_map(|p| by_path.get(p.as_str()).copied())
                };
                let mut found: Vec<(u32, Tier, Rule)> = Vec::new();
                if !r.code {
                    let t = r.target.as_str();
                    if t.contains("://") || t.starts_with("mailto:") || t.starts_with('#') {
                        continue;
                    }
                    if let Some(n) = path_target(t) {
                        found.push((n, Tier::Resolved, Rule::DocLink));
                    }
                } else {
                    let t = r
                        .target
                        .trim()
                        .trim_matches(['"', '\''])
                        .trim_end_matches("()")
                        .trim_end_matches('(');
                    if t.contains('/') && !t.contains(' ') {
                        if let Some(n) = path_target(t) {
                            found.push((n, Tier::Resolved, Rule::DocMention));
                        }
                    } else if !t.is_empty()
                        && t.len() <= 100
                        && t.chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && t.chars()
                            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '#'))
                    {
                        let q = t.replace("::", ".").replace('#', ".");
                        if q.contains('.') {
                            if let Some(v) = by_q.get(&q) {
                                match v.len() {
                                    1 => found.push((v[0], Tier::Resolved, Rule::DocMention)),
                                    2 | 3 => found
                                        .extend(v.iter().map(|&n| (n, Tier::Candidate, Rule::DocMention))),
                                    _ => {}
                                }
                            }
                        } else if looks_like_code(&q)
                            && let Some(v) = by_n.get(q.as_str())
                            && v.len() <= 3
                        {
                            found.extend(v.iter().map(|&n| (n, Tier::Candidate, Rule::DocMention)));
                        }
                    }
                }
                for (dst, tier, rule) in found {
                    if dst == src {
                        continue;
                    }
                    let e = row(dst, tier, rule);
                    best.entry((src, dst))
                        .and_modify(|x| {
                            if e.3 > x.3 {
                                *x = e;
                            }
                        })
                        .or_insert(e);
                }
            }
            let mut rows: Vec<EdgeRow> = best.into_values().collect();
            rows.sort_unstable_by_key(|r| (r.0, r.1));
            edges.extend(rows);
        }
        if !config_keys.is_empty() {
            let mut seen: HashSet<(&str, u32)> = HashSet::new();
            for k in &f.key_refs {
                if !config_keys.contains(k.name.as_str()) {
                    continue;
                }
                let node = k.sym.map(|s| offset[fi as usize] + s).unwrap_or(fi);
                if seen.insert((k.name.as_str(), node)) {
                    uses.push(ConfigUse {
                        key: k.name.clone(),
                        node,
                        file: fi,
                        line: k.at.line,
                    });
                }
            }
        }
    }
    (edges, uses)
}
