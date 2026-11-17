//! usearch HNSW graphs, one per namespace (approximate nearest neighbours).

use crate::{Neighbour, Result, VectorError, VectorStore, merge};
use std::collections::HashMap;
use std::sync::RwLock;
use usearch::{Index, IndexOptions, MetricKind, ScalarKind};

struct Space {
    index: Index,
    ids: Vec<String>,
    keys: HashMap<String, u64>,
}

/// The usearch store.
pub struct Hnsw {
    dims: usize,
    quantization: ScalarKind,
    connectivity: usize,
    expansion_search: usize,
    spaces: RwLock<HashMap<String, Space>>,
}

impl std::fmt::Debug for Hnsw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hnsw").field("dims", &self.dims).finish()
    }
}

fn err(e: impl std::fmt::Display) -> VectorError {
    VectorError(format!("usearch: {e}"))
}

impl Hnsw {
    /// A store of `dims`-dimensional vectors, stored as 32-bit floats or (`int8`) 8-bit integers.
    pub fn new(dims: usize, int8: bool) -> Self {
        Self {
            dims,
            quantization: if int8 { ScalarKind::I8 } else { ScalarKind::F32 },
            connectivity: 16,
            expansion_search: 64,
            spaces: RwLock::new(HashMap::new()),
        }
    }

    fn space(&self) -> Result<Space> {
        let index = Index::new(&IndexOptions {
            dimensions: self.dims,
            metric: MetricKind::Cos,
            quantization: self.quantization,
            connectivity: self.connectivity,
            expansion_add: 128,
            expansion_search: self.expansion_search,
            multi: false,
        })
        .map_err(err)?;
        Ok(Space {
            index,
            ids: Vec::new(),
            keys: HashMap::new(),
        })
    }

    /// Memory the graphs use, in bytes.
    pub fn memory(&self) -> usize {
        self.spaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| s.index.memory_usage())
            .sum()
    }
}

impl VectorStore for Hnsw {
    fn name(&self) -> &'static str {
        if self.quantization == ScalarKind::I8 {
            "usearch-hnsw-int8"
        } else {
            "usearch-hnsw"
        }
    }

    fn add(&self, namespace: &str, items: &[(String, Vec<f32>)]) -> Result<()> {
        let mut m = self.spaces.write().unwrap_or_else(|e| e.into_inner());
        if !m.contains_key(namespace) {
            let s = self.space()?;
            m.insert(namespace.to_string(), s);
        }
        let s = m.get_mut(namespace).expect("inserted");
        s.index.reserve(s.index.size() + items.len()).map_err(err)?;
        for (id, v) in items {
            if v.len() != self.dims {
                return Err(VectorError(format!(
                    "{} dimensions, expected {}",
                    v.len(),
                    self.dims
                )));
            }
            if let Some(k) = s.keys.get(id) {
                s.index.remove(*k).map_err(err)?;
            }
            let key = s.ids.len() as u64;
            s.index.add(key, v).map_err(err)?;
            s.ids.push(id.clone());
            s.keys.insert(id.clone(), key);
        }
        Ok(())
    }

    fn drop_namespace(&self, namespace: &str) -> Result<()> {
        self.spaces
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(namespace);
        Ok(())
    }

    fn search(&self, namespaces: &[String], query: &[f32], k: usize) -> Result<Vec<Neighbour>> {
        self.walk(namespaces, query, k, None)
    }

    /// usearch's filtered search: the predicate is checked during the graph walk, so the top `k` are
    /// the best allowed items (RET-044), not the allowed few of an unfiltered top `k`.
    fn search_where(
        &self,
        namespaces: &[String],
        query: &[f32],
        k: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Neighbour>> {
        self.walk(namespaces, query, k, Some(allow))
    }

    fn len(&self) -> usize {
        self.spaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| s.index.size())
            .sum()
    }
}

impl Hnsw {
    fn walk(
        &self,
        namespaces: &[String],
        query: &[f32],
        k: usize,
        allow: Option<&dyn Fn(&str) -> bool>,
    ) -> Result<Vec<Neighbour>> {
        let m = self.spaces.read().unwrap_or_else(|e| e.into_inner());
        let mut all = Vec::new();
        for ns in namespaces {
            let Some(s) = m.get(ns) else { continue };
            if s.index.size() == 0 {
                continue;
            }
            let r = match allow {
                None => s.index.search(query, k),
                Some(allow) => s.index.filtered_search(query, k, |key| {
                    s.ids.get(key as usize).is_some_and(|id| allow(id))
                }),
            }
            .map_err(err)?;
            for (key, dist) in r.keys.iter().zip(&r.distances) {
                if let Some(id) = s.ids.get(*key as usize) {
                    all.push(Neighbour {
                        namespace: ns.clone(),
                        id: id.clone(),
                        score: 1.0 - dist,
                    });
                }
            }
        }
        Ok(merge(all, k))
    }
}
