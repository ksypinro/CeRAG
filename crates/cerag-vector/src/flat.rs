//! In-house exact search with storage-efficient variants (RET-037).
//!
//! Each namespace holds its vectors contiguously, and optionally:
//! - **reduced dimensions**: the first `dims` components, renormalised (for models trained to allow it);
//! - **int8**: one byte per component with a scale per vector;
//! - **binary**: one bit per component (its sign), compared by Hamming distance.
//!
//! A quantised search scores every vector cheaply, then rescores the best `rescore` candidates (200 by
//! default) at full precision. Full-precision vectors are kept for the rescoring; the saving is in the
//! scan, and in storage when the full vectors live on disk (BP-31 measures the trade).

use crate::{Neighbour, Result, VectorStore, dot, merge, normalise};
use std::collections::HashMap;
use std::sync::RwLock;

/// How candidates are found before rescoring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Every vector at full precision.
    Exact,
    /// int8 scan, then rescoring.
    Int8,
    /// Binary scan, then rescoring.
    Binary,
}

#[derive(Debug, Default)]
struct Space {
    ids: Vec<String>,
    /// Position of each id in `ids`.
    at: HashMap<String, usize>,
    dims: usize,
    full: Vec<f32>,
    codes: Vec<i8>,
    scales: Vec<f32>,
    bits: Vec<u64>,
    words: usize,
}

/// The in-house store.
#[derive(Debug)]
pub struct Flat {
    mode: Mode,
    dims: Option<usize>,
    rescore: usize,
    spaces: RwLock<HashMap<String, Space>>,
}

impl Flat {
    /// A store searching in `mode`, keeping `dims` dimensions (all when `None`), rescoring the top
    /// `rescore` candidates of a quantised scan.
    pub fn new(mode: Mode, dims: Option<usize>, rescore: usize) -> Self {
        Self {
            mode,
            dims,
            rescore: rescore.max(1),
            spaces: RwLock::new(HashMap::new()),
        }
    }

    fn reduce(&self, v: &[f32]) -> Vec<f32> {
        let mut out: Vec<f32> = match self.dims {
            Some(d) if d < v.len() => v[..d].to_vec(),
            _ => v.to_vec(),
        };
        normalise(&mut out);
        out
    }

    /// Bytes held per vector by the scan (the quantised codes) and by rescoring (the full vectors).
    pub fn bytes_per_vector(&self, dims: usize) -> (usize, usize) {
        let d = self.dims.map_or(dims, |r| r.min(dims));
        let scan = match self.mode {
            Mode::Exact => d * 4,
            Mode::Int8 => d + 4,
            Mode::Binary => d.div_ceil(64) * 8,
        };
        (scan, d * 4)
    }
}

fn quantise(v: &[f32]) -> (Vec<i8>, f32) {
    let max = v.iter().fold(0f32, |m, x| m.max(x.abs()));
    let scale = if max > 0.0 { max / 127.0 } else { 1.0 };
    (
        v.iter()
            .map(|x| (x / scale).round().clamp(-127.0, 127.0) as i8)
            .collect(),
        scale,
    )
}

fn bits(v: &[f32]) -> Vec<u64> {
    let mut out = vec![0u64; v.len().div_ceil(64)];
    for (i, x) in v.iter().enumerate() {
        if *x > 0.0 {
            out[i / 64] |= 1 << (i % 64);
        }
    }
    out
}

impl VectorStore for Flat {
    fn name(&self) -> &'static str {
        match self.mode {
            Mode::Exact => "flat-exact",
            Mode::Int8 => "flat-int8",
            Mode::Binary => "flat-binary",
        }
    }

    fn add(&self, namespace: &str, items: &[(String, Vec<f32>)]) -> Result<()> {
        let mut m = self.spaces.write().unwrap_or_else(|e| e.into_inner());
        let s = m.entry(namespace.to_string()).or_default();
        for (id, v) in items {
            let v = self.reduce(v);
            if s.dims == 0 {
                s.dims = v.len();
                s.words = v.len().div_ceil(64);
            }
            if v.len() != s.dims {
                return Err(crate::VectorError(format!(
                    "{} dimensions, expected {}",
                    v.len(),
                    s.dims
                )));
            }
            // Replacing an id (rare: ids are content hashes): drop the old entry.
            if let Some(i) = s.at.remove(id) {
                let d = s.dims;
                s.ids.remove(i);
                s.full.drain(i * d..(i + 1) * d);
                if !s.codes.is_empty() {
                    s.codes.drain(i * d..(i + 1) * d);
                    s.scales.remove(i);
                }
                if !s.bits.is_empty() {
                    s.bits.drain(i * s.words..(i + 1) * s.words);
                }
                for p in s.at.values_mut() {
                    if *p > i {
                        *p -= 1;
                    }
                }
            }
            s.at.insert(id.clone(), s.ids.len());
            s.ids.push(id.clone());
            s.full.extend_from_slice(&v);
            match self.mode {
                Mode::Int8 => {
                    let (c, sc) = quantise(&v);
                    s.codes.extend(c);
                    s.scales.push(sc);
                }
                Mode::Binary => s.bits.extend(bits(&v)),
                Mode::Exact => {}
            }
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
        self.search_where(namespaces, query, k, &|_| true)
    }

    fn search_where(
        &self,
        namespaces: &[String],
        query: &[f32],
        k: usize,
        allow: &dyn Fn(&str) -> bool,
    ) -> Result<Vec<Neighbour>> {
        let q = self.reduce(query);
        let m = self.spaces.read().unwrap_or_else(|e| e.into_inner());
        let mut all = Vec::new();
        for ns in namespaces {
            let Some(s) = m.get(ns) else { continue };
            if s.ids.is_empty() || q.len() != s.dims {
                continue;
            }
            let d = s.dims;
            let full = |i: usize| dot(&q, &s.full[i * d..(i + 1) * d]);
            // The filter applies inside the scan, before any top-k (RET-044).
            let pass: Vec<usize> = (0..s.ids.len()).filter(|i| allow(&s.ids[*i])).collect();
            let candidates: Vec<usize> = match self.mode {
                Mode::Exact => pass,
                Mode::Int8 => {
                    let (qc, qs) = quantise(&q);
                    let mut scored: Vec<(f32, usize)> = pass
                        .iter()
                        .map(|&i| {
                            let c = &s.codes[i * d..(i + 1) * d];
                            let acc: i32 = qc.iter().zip(c).map(|(a, b)| i32::from(*a) * i32::from(*b)).sum();
                            (acc as f32 * qs * s.scales[i], i)
                        })
                        .collect();
                    top(&mut scored, self.rescore.max(k))
                }
                Mode::Binary => {
                    let qb = bits(&q);
                    let mut scored: Vec<(f32, usize)> = pass
                        .iter()
                        .map(|&i| {
                            let b = &s.bits[i * s.words..(i + 1) * s.words];
                            let ham: u32 = qb.iter().zip(b).map(|(x, y)| (x ^ y).count_ones()).sum();
                            (-(ham as f32), i)
                        })
                        .collect();
                    top(&mut scored, self.rescore.max(k))
                }
            };
            let mut rescored: Vec<(f32, usize)> = candidates.into_iter().map(|i| (full(i), i)).collect();
            for (score, i) in top_scored(&mut rescored, k) {
                all.push(Neighbour {
                    namespace: ns.clone(),
                    id: s.ids[i].clone(),
                    score,
                });
            }
        }
        Ok(merge(all, k))
    }

    fn len(&self) -> usize {
        self.spaces
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|s| s.ids.len())
            .sum()
    }
}

fn top(scored: &mut [(f32, usize)], n: usize) -> Vec<usize> {
    top_scored(scored, n).into_iter().map(|(_, i)| i).collect()
}

fn top_scored(scored: &mut [(f32, usize)], n: usize) -> Vec<(f32, usize)> {
    let n = n.min(scored.len());
    if n == 0 {
        return Vec::new();
    }
    scored.select_nth_unstable_by(n - 1, |a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out = scored[..n].to_vec();
    out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::Corpus;

    #[test]
    fn exact_quantised_and_reduced_searches_agree_on_the_nearest() {
        let c = Corpus::clustered(2_000, 64, 20, 4, 7);
        for mode in [Mode::Exact, Mode::Int8, Mode::Binary] {
            let s = Flat::new(mode, None, 200);
            c.load(&s).unwrap();
            assert_eq!(s.len(), 2_000);
            // Querying with a stored vector finds it first.
            let (ns, id, v) = &c.items[123];
            let r = s.search(std::slice::from_ref(ns), v, 5).unwrap();
            assert_eq!(&r[0].id, id, "{mode:?}");
            assert!((r[0].score - 1.0).abs() < 1e-4);
        }
        // Namespaces not selected are never searched.
        let s = Flat::new(Mode::Exact, None, 200);
        c.load(&s).unwrap();
        let (ns, _, v) = &c.items[0];
        let other: Vec<String> = c.namespaces().into_iter().filter(|n| n != ns).take(1).collect();
        assert!(
            s.search(&other, v, 10)
                .unwrap()
                .iter()
                .all(|n| n.namespace != *ns)
        );
        // Reduced dimensions still find the item.
        let r = Flat::new(Mode::Exact, Some(32), 200);
        c.load(&r).unwrap();
        assert_eq!(
            r.search(std::slice::from_ref(ns), v, 1).unwrap()[0].id,
            c.items[0].1
        );
        assert_eq!(
            Flat::new(Mode::Binary, None, 200).bytes_per_vector(384),
            (48, 1536)
        );
        // A filter applies before the top k: the best allowed items, not the allowed few of the best.
        let only_odd = |id: &str| id.trim_start_matches("item").parse::<usize>().unwrap_or(0) % 2 == 1;
        let got = s.search_where(&c.namespaces(), v, 10, &only_odd).unwrap();
        assert_eq!(got.len(), 10);
        assert!(got.iter().all(|n| only_odd(&n.id)));
        // Adding an id again replaces its vector, wherever it is.
        for mode in [Mode::Exact, Mode::Int8, Mode::Binary] {
            let s = Flat::new(mode, None, 200);
            let ns = "r".to_string();
            let item = |i: usize| (format!("i{i}"), c.items[i].2.clone());
            s.add(&ns, &[item(0), item(1), item(2)]).unwrap();
            s.add(&ns, &[("i1".to_string(), c.items[3].2.clone())]).unwrap();
            assert_eq!(s.len(), 3);
            let r = s.search(std::slice::from_ref(&ns), &c.items[3].2, 1).unwrap();
            assert_eq!(r[0].id, "i1", "{mode:?}");
            let r = s.search(std::slice::from_ref(&ns), &c.items[2].2, 1).unwrap();
            assert_eq!(r[0].id, "i2", "{mode:?}");
        }
    }
}
