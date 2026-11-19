//! Dense retrieval for `search` (BP-30: RET-033, RET-037, RET-042, RET-044, SEC-083).
//!
//! A generation with a `vector` layer has an embedding set: each chunk's vector, file, lines and space
//! (code or text). On first use the engine loads it into a vector store, one namespace per space, and
//! keeps it for the generation. A query is embedded through the model gateway with the model the
//! generation was built with; the store is searched with the call's filters applied inside the search,
//! before the top k (RET-044). Hits are chunk ranges; no vector ever leaves this module (SEC-083).

use crate::view::{FileInfo, View};
use cerag_catalog::embed::{Embedded, VectorBlock, set_of};
use cerag_lexical::Hit;
use cerag_models::gateway::{Caller, Gateway};
use cerag_models::{EmbeddingProvider, InputType};
use cerag_vector::VectorStore;
use cerag_vector::flat::{Flat, Mode};
use cerag_vector::hnsw::Hnsw;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Which store holds a generation's vectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Backend {
    /// An int8 scan with the top 200 rescored at full precision up to [`HNSW_ABOVE`] vectors, usearch
    /// HNSW above (docs/adr/0018).
    #[default]
    Auto,
    /// Always exact, at full precision.
    Exact,
    /// Always HNSW.
    Hnsw,
}

/// Above this many vectors in a generation, `Auto` uses HNSW. Below it the int8 scan is fast enough
/// (2.6 ms p95 at 100,000 vectors of 384 dimensions) and a graph would cost seconds to build on load.
pub const HNSW_ABOVE: usize = 500_000;

/// A generation's loaded vectors.
pub struct DenseIndex {
    /// `provider/id@version`.
    pub model: String,
    /// Dimensions.
    pub dims: usize,
    store: Box<dyn VectorStore>,
    meta: HashMap<String, Embedded>,
}

impl std::fmt::Debug for DenseIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DenseIndex")
            .field("model", &self.model)
            .field("dims", &self.dims)
            .finish()
    }
}

/// Loaded indexes, a few generations deep.
#[derive(Default)]
pub struct DenseCache(Mutex<Vec<(String, Arc<DenseIndex>)>>);

impl std::fmt::Debug for DenseCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DenseCache")
    }
}

impl DenseCache {
    /// Drops everything.
    pub fn clear(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Why dense retrieval did not run for a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unavailable {
    /// The generation has no vector layer (`cerag index --embed` builds one).
    NotBuilt,
    /// The model the vectors were built with is not configured here.
    NoModel(String),
    /// The vector layer could not be loaded or searched, or the gateway or model failed.
    Model(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NotBuilt => f.write_str("the dense index is not built (`cerag index --embed`)"),
            Unavailable::NoModel(m) => write!(f, "the embedding model {m} is not configured here"),
            Unavailable::Model(e) => write!(f, "{e}"),
        }
    }
}

/// The embedding model a set was built with: one configured with that identity, or the built-in
/// embedder at the set's dimensions.
pub fn model_for(
    configured: &[Arc<dyn EmbeddingProvider>],
    key: &str,
    dims: usize,
) -> Option<Arc<dyn EmbeddingProvider>> {
    if let Some(m) = configured.iter().find(|m| m.info().key() == key) {
        return Some(m.clone());
    }
    let local = cerag_models::adapters::local::HashEmbedder::new(dims as u32);
    (local.info().key() == key).then(|| Arc::new(local) as Arc<dyn EmbeddingProvider>)
}

fn load(view: &View<'_>, backend: Backend) -> Result<Option<DenseIndex>, String> {
    let View::Indexed(i) = view else {
        return Ok(None);
    };
    let Some(set) = set_of(&i.index.store, &i.generation).map_err(|e| {
        format!("the vector layer cannot be read ({e}); rebuild it with `cerag index --embed`")
    })?
    else {
        return Ok(None);
    };
    let mut by_space: HashMap<String, Vec<(String, Vec<f32>)>> = HashMap::new();
    let mut dims = 0;
    let mut meta = HashMap::with_capacity(set.vectors.len());
    // The packed blocks: a few reads for the whole set.
    let mut rows: Vec<Vec<f32>> = Vec::with_capacity(set.vectors.len());
    for h in &set.blocks {
        let key = cerag_cas::SegmentKey::from_hex(h).ok_or_else(|| format!("bad vector block key {h}"))?;
        let b: VectorBlock = cerag_cas::SegmentStore::get(&i.index.store, &key)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("vector block {h} is missing"))?;
        let d = (b.dims as usize).max(1);
        rows.extend(b.data.chunks_exact(d).map(<[f32]>::to_vec));
    }
    let packed = rows.len() == set.vectors.len();
    let mut rows = rows.into_iter();
    for e in set.vectors {
        let v = if packed {
            rows.next().unwrap_or_default()
        } else {
            // A set without blocks: one read per vector.
            let Some(key) = cerag_cas::SegmentKey::from_hex(&e.key) else {
                continue;
            };
            let Some(v) =
                cerag_cas::SegmentStore::get::<cerag_models::pipeline::Stored>(&i.index.store, &key)
                    .map_err(|e| e.to_string())?
            else {
                continue;
            };
            v.to_f32()
        };
        dims = v.len();
        by_space
            .entry(e.space.clone())
            .or_default()
            .push((e.chunk.clone(), v));
        meta.insert(e.chunk.clone(), e);
    }
    let n = meta.len();
    let store: Box<dyn VectorStore> = match backend {
        Backend::Hnsw => Box::new(Hnsw::new(dims, false)),
        Backend::Auto if n > HNSW_ABOVE => Box::new(Hnsw::new(dims, false)),
        Backend::Auto => Box::new(Flat::new(Mode::Int8, None, 200)),
        Backend::Exact => Box::new(Flat::new(Mode::Exact, None, 200)),
    };
    for (space, items) in by_space {
        store.add(&space, &items).map_err(|e| e.to_string())?;
    }
    Ok(Some(DenseIndex {
        model: set.model,
        dims,
        store,
        meta,
    }))
}

/// Everything dense retrieval needs from the engine.
pub struct Dense<'a> {
    /// Loaded indexes.
    pub cache: &'a DenseCache,
    /// The gateway queries are embedded through.
    pub gateway: &'a Gateway,
    /// Configured embedding models.
    pub models: &'a [Arc<dyn EmbeddingProvider>],
    /// Store choice.
    pub backend: Backend,
    /// The repository (for policy and attribution).
    pub repo: &'a str,
}

impl Dense<'_> {
    fn index(&self, view: &View<'_>) -> Result<Option<Arc<DenseIndex>>, String> {
        let gen_id = view.generation_id();
        {
            let c = self.cache.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, idx)) = c.iter().find(|(g, _)| *g == gen_id) {
                return Ok(Some(idx.clone()));
            }
        }
        let Some(idx) = cerag_telemetry::recorder::stage("load_vectors", || load(view, self.backend))? else {
            return Ok(None);
        };
        let idx = Arc::new(idx);
        let mut c = self.cache.0.lock().unwrap_or_else(|e| e.into_inner());
        c.retain(|(g, _)| *g != gen_id);
        c.push((gen_id, idx.clone()));
        if c.len() > 4 {
            c.remove(0);
        }
        Ok(Some(idx))
    }

    /// The `k` nearest chunks to `query` in a space, among files `allow` admits, as hits.
    pub fn search(
        &self,
        view: &View<'_>,
        query: &str,
        space: crate::router::Space,
        k: usize,
        files: &HashMap<String, FileInfo>,
        allow: &dyn Fn(&FileInfo) -> bool,
    ) -> Result<Vec<Hit>, Unavailable> {
        let idx = self
            .index(view)
            .map_err(Unavailable::Model)?
            .ok_or(Unavailable::NotBuilt)?;
        let model = model_for(self.models, &idx.model, idx.dims)
            .ok_or_else(|| Unavailable::NoModel(idx.model.clone()))?;
        let caller = Caller {
            tenant: "local".into(),
            repo: self.repo.to_string(),
            task_class: Some("search".into()),
            task_id: None,
        };
        let q = self
            .gateway
            .embed(
                model.as_ref(),
                &caller,
                &[query.to_string()],
                InputType::Query,
                None,
            )
            .map_err(|e| Unavailable::Model(format!("the embedding model is unavailable: {e}")))?;
        let Some(qv) = q.vectors.into_iter().next() else {
            return Ok(Vec::new());
        };
        let pass = |chunk: &str| {
            idx.meta
                .get(chunk)
                .and_then(|m| files.get(&m.path))
                .is_some_and(allow)
        };
        let found = idx
            .store
            .search_where(&[space.name().to_string()], &qv, k, &pass)
            .map_err(|e| Unavailable::Model(e.to_string()))?;
        Ok(found
            .into_iter()
            .filter_map(|n| {
                let m = idx.meta.get(&n.id)?;
                let f = files.get(&m.path)?;
                // An empty file has no line to cite (BP-33: a chunk of an empty `py.typed` was cited at
                // line 1, and failed validation).
                if f.size == 0 {
                    return None;
                }
                Some(Hit {
                    path: m.path.clone(),
                    blob: String::new(),
                    language: f.language.clone(),
                    tier: 1,
                    classes: f.classes,
                    start_line: m.start_line,
                    end_line: m.end_line,
                    match_lines: Vec::new(),
                    score: f64::from(n.score),
                    reason: format!("dense: {} similarity {:.3}", space.name(), n.score),
                    symbol: None,
                    also_in: Vec::new(),
                })
            })
            .collect())
    }
}
