//! The bake-off harness (BP-30): a synthetic clustered corpus spread over namespaces, held-out queries
//! near it, and per-backend recall against exact search, filtered-search latency and build time.

use crate::flat::{Flat, Mode};
use crate::{Result, VectorStore, normalise};
use serde::Serialize;
use std::time::{Duration, Instant};

/// A deterministic pseudo-random stream (no `rand` dependency): BLAKE3 in extendable-output mode.
pub struct Stream(blake3::OutputReader);

impl Stream {
    /// A stream from a seed.
    pub fn new(seed: u64) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(&seed.to_le_bytes());
        Self(h.finalize_xof())
    }

    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f32 {
        let mut b = [0u8; 4];
        self.0.fill(&mut b);
        (u32::from_le_bytes(b) >> 8) as f32 / (1u32 << 24) as f32
    }

    /// Standard normal (Box-Muller).
    pub fn normal(&mut self) -> f32 {
        let (u, v) = (self.uniform().max(1e-7), self.uniform());
        (-2.0 * u.ln()).sqrt() * (std::f32::consts::TAU * v).cos()
    }
}

/// A corpus: items (namespace, id, unit vector) and queries near held-out points.
pub struct Corpus {
    /// Items.
    pub items: Vec<(String, String, Vec<f32>)>,
    /// Queries: (the namespace whose point it perturbs, the query vector).
    pub queries: Vec<(String, Vec<f32>)>,
    /// Dimensions.
    pub dims: usize,
}

impl Corpus {
    /// `n` items of `dims` dimensions in `clusters` Gaussian clusters, spread round-robin over
    /// `namespaces`; one query per 100 items, each a perturbed copy of a point not in the corpus.
    pub fn clustered(n: usize, dims: usize, clusters: usize, namespaces: usize, seed: u64) -> Self {
        let mut r = Stream::new(seed);
        let centres: Vec<Vec<f32>> = (0..clusters.max(1))
            .map(|_| {
                let mut c: Vec<f32> = (0..dims).map(|_| r.normal()).collect();
                normalise(&mut c);
                c
            })
            .collect();
        let point = |r: &mut Stream| {
            let c = &centres[(r.uniform() * centres.len() as f32) as usize % centres.len()];
            let mut v: Vec<f32> = c
                .iter()
                .map(|x| x + 0.35 * r.normal() / (dims as f32).sqrt() * 4.0)
                .collect();
            normalise(&mut v);
            v
        };
        let items = (0..n)
            .map(|i| {
                (
                    format!("ns{:04}", i % namespaces.max(1)),
                    format!("item{i}"),
                    point(&mut r),
                )
            })
            .collect();
        let queries = (0..(n / 100).max(10))
            .map(|i| (format!("ns{:04}", i % namespaces.max(1)), point(&mut r)))
            .collect();
        Self { items, queries, dims }
    }

    /// Namespaces, sorted.
    pub fn namespaces(&self) -> Vec<String> {
        let mut v: Vec<String> = self.items.iter().map(|i| i.0.clone()).collect();
        v.sort();
        v.dedup();
        v
    }

    /// Adds every item to a store, namespace by namespace.
    pub fn load(&self, store: &dyn VectorStore) -> Result<()> {
        let mut by_ns: std::collections::BTreeMap<&str, Vec<(String, Vec<f32>)>> = Default::default();
        for (ns, id, v) in &self.items {
            by_ns.entry(ns).or_default().push((id.clone(), v.clone()));
        }
        for (ns, items) in by_ns {
            store.add(ns, &items)?;
        }
        Ok(())
    }
}

/// One backend's results.
#[derive(Debug, Clone, Serialize)]
pub struct Measured {
    /// Backend.
    pub backend: String,
    /// Items.
    pub items: usize,
    /// Building the index, ms.
    pub build_ms: u64,
    /// Recall at `k` against exact search, searching one namespace.
    pub recall_one: f64,
    /// Recall at `k`, searching the caller's readable namespaces (a filter).
    pub recall_filtered: f64,
    /// p50 and p95 latency searching one namespace, ms.
    pub one_ms: (f64, f64),
    /// p50 and p95 latency searching the readable namespaces, ms.
    pub filtered_ms: (f64, f64),
    /// Namespaces searched in the filtered case.
    pub readable: usize,
}

fn quantiles(v: &mut [Duration]) -> (f64, f64) {
    v.sort();
    let q = |p: f64| {
        v[((v.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(v.len() - 1)]
        .as_secs_f64()
            * 1e3
    };
    (q(0.5), q(0.95))
}

/// Measures a store on a corpus: build, then for each query a search of its own namespace and a
/// search of `readable` namespaces (the permission filter), each against exact search's top `k`.
pub fn measure(store: &dyn VectorStore, c: &Corpus, k: usize, readable: usize) -> Result<Measured> {
    let started = Instant::now();
    c.load(store)?;
    let build_ms = started.elapsed().as_millis() as u64;
    let exact = Flat::new(Mode::Exact, None, k);
    c.load(&exact)?;
    let all = c.namespaces();
    let (mut one_t, mut filt_t) = (Vec::new(), Vec::new());
    let (mut r_one, mut r_filt) = (0.0, 0.0);
    for (i, (ns, q)) in c.queries.iter().enumerate() {
        let one = std::slice::from_ref(ns);
        // The readable set: `readable` namespaces starting at the query's own.
        let start = all.iter().position(|n| n == ns).unwrap_or(0);
        let set: Vec<String> = (0..readable.min(all.len()))
            .map(|j| all[(start + j * 7 + i) % all.len()].clone())
            .collect();
        let truth_one = exact.search(one, q, k)?;
        let truth_set = exact.search(&set, q, k)?;
        let t = Instant::now();
        let got_one = store.search(one, q, k)?;
        one_t.push(t.elapsed());
        let t = Instant::now();
        let got_set = store.search(&set, q, k)?;
        filt_t.push(t.elapsed());
        let hit = |truth: &[crate::Neighbour], got: &[crate::Neighbour]| {
            let n = truth.len().max(1) as f64;
            truth
                .iter()
                .filter(|x| got.iter().any(|g| g.id == x.id && g.namespace == x.namespace))
                .count() as f64
                / n
        };
        r_one += hit(&truth_one, &got_one);
        r_filt += hit(&truth_set, &got_set);
    }
    let n = c.queries.len() as f64;
    Ok(Measured {
        backend: store.name().to_string(),
        items: store.len(),
        build_ms,
        recall_one: r_one / n,
        recall_filtered: r_filt / n,
        one_ms: quantiles(&mut one_t),
        filtered_ms: quantiles(&mut filt_t),
        readable,
    })
}

/// Recall at `k` and p50 and p95 latency (ms) of [`VectorStore::search_where`] over every namespace of
/// an already loaded store, keeping items that pass `allow` (a path or language filter inside one
/// repository), against exact search with the same filter.
pub fn measure_where(
    store: &dyn VectorStore,
    c: &Corpus,
    k: usize,
    allow: &dyn Fn(&str) -> bool,
) -> Result<(f64, (f64, f64))> {
    let exact = Flat::new(Mode::Exact, None, k);
    c.load(&exact)?;
    let all = c.namespaces();
    let mut t = Vec::new();
    let mut recall = 0.0;
    for (_, q) in &c.queries {
        let truth = exact.search_where(&all, q, k, allow)?;
        let started = Instant::now();
        let got = store.search_where(&all, q, k, allow)?;
        t.push(started.elapsed());
        let n = truth.len().max(1) as f64;
        recall += truth.iter().filter(|x| got.iter().any(|g| g.id == x.id)).count() as f64 / n;
    }
    Ok((recall / c.queries.len().max(1) as f64, quantiles(&mut t)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hnsw::Hnsw;
    use crate::sqlite::SqliteVec;

    #[test]
    fn every_backend_finds_the_true_neighbours_on_a_small_corpus() {
        let c = Corpus::clustered(3_000, 32, 12, 10, 3);
        let backends: Vec<Box<dyn VectorStore>> = vec![
            Box::new(Flat::new(Mode::Exact, None, 200)),
            Box::new(Flat::new(Mode::Int8, None, 200)),
            Box::new(Flat::new(Mode::Binary, None, 200)),
            Box::new(Hnsw::new(32, false)),
            Box::new(SqliteVec::open(None, 32).unwrap()),
        ];
        for b in backends {
            let m = measure(b.as_ref(), &c, 10, 3).unwrap();
            assert_eq!(m.items, 3_000, "{}", m.backend);
            assert!(m.recall_one >= 0.95, "{}: {m:?}", m.backend);
            assert!(m.recall_filtered >= 0.95, "{}: {m:?}", m.backend);
            // A filter admitting 1 item in 20 applies before the top k.
            let allow = |id: &str| id.trim_start_matches("item").parse::<u64>().unwrap_or(1) % 20 == 0;
            let (recall, _) = measure_where(b.as_ref(), &c, 10, &allow).unwrap();
            assert!(recall >= 0.9, "{} filtered: {recall}", m.backend);
        }
        assert!(
            SqliteVec::open(None, 4)
                .unwrap()
                .version()
                .unwrap()
                .starts_with('v')
        );
    }

    #[test]
    fn dropping_a_namespace_removes_it_everywhere() {
        let c = Corpus::clustered(300, 16, 3, 3, 9);
        let backends: Vec<Box<dyn VectorStore>> = vec![
            Box::new(Flat::new(Mode::Exact, None, 200)),
            Box::new(Hnsw::new(16, true)),
            Box::new(SqliteVec::open(None, 16).unwrap()),
        ];
        for b in backends {
            c.load(b.as_ref()).unwrap();
            b.drop_namespace("ns0000").unwrap();
            assert_eq!(b.len(), 200, "{}", b.name());
            let (_, _, v) = &c.items[0];
            assert!(
                b.search(&["ns0000".to_string()], v, 5).unwrap().is_empty(),
                "{}",
                b.name()
            );
        }
    }
}
