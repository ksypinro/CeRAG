//! Vector indexes (BP-30: RET-033, RET-037, RET-044, SEC-068, SEC-083).
//!
//! [`VectorStore`] is what dense retrieval needs: add vectors to a namespace, drop a namespace, and
//! search a set of namespaces for the nearest neighbours of a query. A namespace is one repository's
//! space (`<repo>/code` or `<repo>/text`, RET-033). Permission filtering is namespace selection: the
//! caller's readable repositories choose the namespaces before any search, never after (RET-044).
//!
//! Backends:
//! - [`flat::Flat`]: in-house exact search, with reduced dimensions and int8 or binary quantisation
//!   and full-precision rescoring of the top candidates (RET-037);
//! - [`hnsw::Hnsw`]: usearch's HNSW graphs, one per namespace;
//! - [`sqlite::SqliteVec`]: the sqlite-vec SQLite extension, a `vec0` table partitioned by namespace;
//! - pgvector, for servers, in `cerag-server` (it shares the Postgres connection stack).
//!
//! [`bench`] compares them on recall against exact search, filtered-search latency and build time
//! (docs/adr/0018).
//!
//! **Confidentiality (SEC-083).** Vectors are treated as invertible to their source text. No
//! interface returns them: [`VectorStore::search`] returns ids and scores only.

pub mod bench;
pub mod flat;
pub mod hnsw;
pub mod sqlite;

use serde::{Deserialize, Serialize};

/// A store failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorError(pub String);

impl std::fmt::Display for VectorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "vector store: {}", self.0)
    }
}

impl std::error::Error for VectorError {}

/// Result.
pub type Result<T> = std::result::Result<T, VectorError>;

/// One neighbour: where it is, which item, how similar (cosine, higher is nearer). Never the vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Neighbour {
    /// Namespace.
    pub namespace: String,
    /// Item id (a chunk id).
    pub id: String,
    /// Cosine similarity.
    pub score: f32,
}

/// A vector index over namespaces.
pub trait VectorStore: Send + Sync {
    /// Backend name.
    fn name(&self) -> &'static str;
    /// Adds (or replaces) items in a namespace. Vectors are unit length.
    fn add(&self, namespace: &str, items: &[(String, Vec<f32>)]) -> Result<()>;
    /// Removes a namespace and everything in it.
    fn drop_namespace(&self, namespace: &str) -> Result<()>;
    /// The `k` nearest items to `query` in `namespaces`, best first. Namespaces not held are skipped.
    fn search(&self, namespaces: &[String], query: &[f32], k: usize) -> Result<Vec<Neighbour>>;
    /// [`VectorStore::search`] over items that pass `allow` (an id filter: path, language, class),
    /// applied before the top `k` is taken (RET-044). The default searches deeper and filters; stores
    /// that can filter inside the scan override it.
    fn search_where(
        &self,
        namespaces: &[String],
        query: &[f32],
        k: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Neighbour>> {
        let mut depth = k.max(1) * 4;
        loop {
            let got = self.search(namespaces, query, depth)?;
            let exhausted = got.len() < depth;
            let kept: Vec<Neighbour> = got.into_iter().filter(|n| allow(&n.id)).collect();
            if kept.len() >= k || exhausted || depth >= 4_096 {
                return Ok(kept.into_iter().take(k).collect());
            }
            depth *= 4;
        }
    }
    /// Items held.
    fn len(&self) -> usize;
    /// Whether nothing is held.
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Cosine similarity of unit vectors.
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Unit length.
pub fn normalise(v: &mut [f32]) {
    let n = dot(v, v).sqrt();
    if n > 0.0 {
        for x in v.iter_mut() {
            *x /= n;
        }
    }
}

/// Merges per-namespace results into one top `k`.
pub fn merge(mut all: Vec<Neighbour>, k: usize) -> Vec<Neighbour> {
    all.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| (&a.namespace, &a.id).cmp(&(&b.namespace, &b.id)))
    });
    all.truncate(k);
    all
}
