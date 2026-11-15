//! Near-duplicate clusters (ING-052, BP-19).
//!
//! Every file and every larger definition has a MinHash fingerprint from parsing
//! ([`cerag_facts::similarity`]). Locality-sensitive hashing over 32 bands of 4 bytes proposes pairs;
//! a pair whose estimated Jaccard similarity is at least [`THRESHOLD`] is joined, and the joined
//! groups (by union-find) are the clusters. Files join only files and definitions only definitions,
//! and a definition is never joined with an enclosing one. The context assembler collapses each cluster to one representative and lists
//! the other locations (CTX-020 to CTX-022).

use crate::summary::FileSummary;
use cerag_facts::similarity::{bands, similarity};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Least estimated Jaccard similarity of shingle sets for two definitions to be near-duplicates.
pub const THRESHOLD: f64 = 0.8;
/// Buckets with more members are compared only against their first few, so boilerplate shared by
/// thousands of definitions costs linear time.
const MAX_BUCKET: usize = 64;
/// Members of an oversize bucket each member is compared with.
const OVERSIZE_PROBES: usize = 4;

/// The near-duplicate clusters of a generation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Similarity {
    /// Clusters of node ids, each sorted, with at least two members; ordered by first member.
    pub clusters: Vec<Vec<u32>>,
    /// (node, cluster index), sorted by node.
    pub of: Vec<(u32, u32)>,
    /// Nodes with a fingerprint.
    pub fingerprinted: u32,
}

impl Similarity {
    /// The cluster a node belongs to, members sorted (the node included).
    pub fn cluster_of(&self, node: u32) -> Option<&[u32]> {
        let i = self.of.binary_search_by_key(&node, |x| x.0).ok()?;
        self.clusters.get(self.of[i].1 as usize).map(Vec::as_slice)
    }
}

fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        let p = parent[parent[x as usize] as usize];
        parent[x as usize] = p;
        x = p;
    }
    x
}

/// Clusters the fingerprints of `files` (the link step's summaries, in file order). Node ids follow
/// the link table's layout: files first, then each file's symbols in order.
pub fn cluster(files: &[FileSummary]) -> Similarity {
    // (node, file, outline index or None, fingerprint)
    let mut items: Vec<(u32, u32, Option<u32>, &[u8])> = Vec::new();
    let mut next_sym = files.len() as u32;
    for (fi, f) in files.iter().enumerate() {
        for fp in &f.fingerprints {
            let node = match fp.symbol {
                None => fi as u32,
                Some(k) if (k as usize) < f.syms.len() => next_sym + k,
                Some(_) => continue,
            };
            items.push((node, fi as u32, fp.symbol, &fp.minhash));
        }
        next_sym += f.syms.len() as u32;
    }
    items.sort_by_key(|x| x.0);
    items.dedup_by_key(|x| x.0);
    let n = items.len();
    let mut buckets: HashMap<u64, Vec<u32>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        for k in bands(it.3) {
            buckets.entry(k).or_default().push(i as u32);
        }
    }
    // An item may not join its own file or an enclosing definition.
    let nested = |a: usize, b: usize| -> bool {
        let (x, y) = (&items[a], &items[b]);
        if x.1 != y.1 {
            return false;
        }
        let syms = &files[x.1 as usize].syms;
        let encloses = |outer: Option<u32>, inner: Option<u32>| -> bool {
            let Some(mut cur) = inner else {
                return false;
            };
            loop {
                match syms.get(cur as usize).and_then(|s| s.parent) {
                    Some(p) if Some(p) == outer => return true,
                    Some(p) => cur = p,
                    None => return outer.is_none(),
                }
            }
        };
        encloses(x.2, y.2) || encloses(y.2, x.2)
    };
    let mut parent: Vec<u32> = (0..n as u32).collect();
    let mut keys: Vec<&u64> = buckets.keys().collect();
    keys.sort();
    for k in keys {
        let members = &buckets[k];
        if members.len() < 2 {
            continue;
        }
        let probes = if members.len() > MAX_BUCKET {
            OVERSIZE_PROBES
        } else {
            members.len()
        };
        for (j, &b) in members.iter().enumerate() {
            for &a in &members[..j.min(probes)] {
                // Files join files and definitions join definitions, so a cluster never mixes a
                // file with a definition (transitively, its own).
                if items[a as usize].2.is_none() != items[b as usize].2.is_none() {
                    continue;
                }
                let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                if ra == rb || nested(a as usize, b as usize) {
                    continue;
                }
                if similarity(items[a as usize].3, items[b as usize].3) >= THRESHOLD {
                    let (lo, hi) = (ra.min(rb), ra.max(rb));
                    parent[hi as usize] = lo;
                }
            }
        }
    }
    let mut groups: std::collections::BTreeMap<u32, Vec<u32>> = std::collections::BTreeMap::new();
    for i in 0..n as u32 {
        let r = find(&mut parent, i);
        groups.entry(r).or_default().push(items[i as usize].0);
    }
    let mut clusters: Vec<Vec<u32>> = groups.into_values().filter(|g| g.len() > 1).collect();
    for c in &mut clusters {
        c.sort_unstable();
    }
    clusters.sort();
    let mut of: Vec<(u32, u32)> = clusters
        .iter()
        .enumerate()
        .flat_map(|(ci, c)| c.iter().map(move |&m| (m, ci as u32)))
        .collect();
    of.sort_unstable();
    Similarity {
        clusters,
        of,
        fingerprinted: n as u32,
    }
}
