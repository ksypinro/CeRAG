//! Canary queries and shadow reads (BP-25: INC-053, INC-070).
//!
//! A canary is a stored query with known answers: paths that must appear in its top results. Canaries
//! run against each newly published generation; a failing one raises an alarm. The same machinery
//! compares two generations on a set of queries (shadow reads), which is how a side-by-side build is
//! judged before its switch.

use crate::{CatalogError, GenerationRecord};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_lexical::search::{Filters, Limits};
use serde::{Deserialize, Serialize};

type Result<T> = std::result::Result<T, CatalogError>;

/// How a canary searches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Ranked full-text search.
    #[default]
    Ranked,
    /// Symbol-name search.
    Symbol,
}

/// A stored query with known answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Canary {
    /// Name, unique per repository.
    pub name: String,
    /// The query.
    pub query: String,
    /// How to search.
    #[serde(default)]
    pub mode: Mode,
    /// Paths that must be among the top results.
    pub expect: Vec<String>,
    /// How many results count.
    #[serde(default = "ten")]
    pub top_k: usize,
}

fn ten() -> usize {
    10
}

/// The outcome of one canary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Outcome {
    /// The canary.
    pub name: String,
    /// The generation it ran against.
    pub generation: String,
    /// Every expected path was found.
    pub passed: bool,
    /// Expected paths not found.
    pub missing: Vec<String>,
}

/// The lexical shards of a generation from any store, with the base documents an overlay hides.
pub fn shards<S: SegmentStore>(
    store: &S,
    rec: &GenerationRecord,
) -> Result<(Vec<cerag_lexical::Shard>, std::collections::HashSet<String>)> {
    let mut out = Vec::new();
    for k in rec.indexes.get("lexical").into_iter().flatten() {
        let key =
            SegmentKey::from_hex(k).ok_or_else(|| CatalogError::Corrupt(format!("bad shard key {k}")))?;
        out.push(
            store
                .get(&key)
                .map_err(|e| CatalogError::Corrupt(e.to_string()))?
                .ok_or_else(|| CatalogError::Corrupt(format!("shard {k} is missing")))?,
        );
    }
    let mut hidden = std::collections::HashSet::new();
    for k in rec.indexes.get("overlay").into_iter().flatten() {
        let key =
            SegmentKey::from_hex(k).ok_or_else(|| CatalogError::Corrupt(format!("bad overlay key {k}")))?;
        let o: crate::OverlayIndex = store
            .get(&key)
            .map_err(|e| CatalogError::Corrupt(e.to_string()))?
            .ok_or_else(|| CatalogError::Corrupt(format!("overlay {k} is missing")))?;
        if o.replaces_base {
            out.clear();
            hidden.clear();
        } else {
            hidden.extend(o.hidden);
        }
        out.push(o.shard);
    }
    Ok((out, hidden))
}

/// The distinct paths of a query's top `k` results in a generation, best first.
pub fn top_paths<S: SegmentStore>(
    store: &S,
    rec: &GenerationRecord,
    query: &str,
    mode: Mode,
    k: usize,
) -> Result<Vec<String>> {
    let (shards, hidden) = shards(store, rec)?;
    let filters = Filters {
        hidden,
        ..Default::default()
    };
    let limits = Limits {
        max_results: k.max(1) * 4,
        ..Default::default()
    };
    let r = match mode {
        Mode::Ranked => cerag_lexical::search::ranked(&shards, query, &filters, &limits),
        Mode::Symbol => cerag_lexical::search::symbols(&shards, query, &filters, &limits),
    };
    let mut out: Vec<String> = Vec::new();
    for h in r.hits {
        if !out.contains(&h.path) {
            out.push(h.path);
        }
        if out.len() == k {
            break;
        }
    }
    Ok(out)
}

/// Runs a canary against a generation.
pub fn run<S: SegmentStore>(store: &S, rec: &GenerationRecord, c: &Canary) -> Result<Outcome> {
    let found = top_paths(store, rec, &c.query, c.mode, c.top_k)?;
    let missing: Vec<String> = c.expect.iter().filter(|p| !found.contains(p)).cloned().collect();
    Ok(Outcome {
        name: c.name.clone(),
        generation: rec.id.clone(),
        passed: missing.is_empty(),
        missing,
    })
}

/// How two generations compare on a set of queries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    /// Queries compared.
    pub queries: usize,
    /// Mean overlap of the top-k paths (intersection over union; 1.0 is identical).
    pub mean_overlap: f64,
    /// Queries whose overlap is below the threshold, with their overlap.
    pub divergent: Vec<(String, f64)>,
}

/// Shadow reads (INC-070): each query on both generations, compared by the overlap of their top-k
/// paths.
pub fn shadow<S: SegmentStore>(
    store: &S,
    old: &GenerationRecord,
    new: &GenerationRecord,
    queries: &[(String, Mode)],
    k: usize,
    threshold: f64,
) -> Result<Shadow> {
    let mut total = 0.0;
    let mut divergent = Vec::new();
    for (q, mode) in queries {
        let a = top_paths(store, old, q, *mode, k)?;
        let b = top_paths(store, new, q, *mode, k)?;
        let inter = a.iter().filter(|p| b.contains(p)).count();
        let union = a.len() + b.len() - inter;
        let overlap = if union == 0 {
            1.0
        } else {
            inter as f64 / union as f64
        };
        total += overlap;
        if overlap < threshold {
            divergent.push((q.clone(), (overlap * 1000.0).round() / 1000.0));
        }
    }
    Ok(Shadow {
        queries: queries.len(),
        mean_overlap: if queries.is_empty() {
            1.0
        } else {
            total / queries.len() as f64
        },
        divergent,
    })
}
