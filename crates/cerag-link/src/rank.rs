//! Importance (ING-051) and personalised ranking (GRA-092, BP-18).
//!
//! - **File graph.** Resolved and exact uses between files (calls, instantiations, references,
//!   imports, inheritance, overrides; a file's own symbols count as the file), aggregated per pair and
//!   weighted by `ln(1 + uses)`. Self-loops are dropped.
//! - **Importance.** PageRank with damping 0.85 over the file graph, and over the node graph (files
//!   and symbols, the same edges at node level). Rank flows from a user to what it uses, so heavily
//!   used code ranks high. Mass on nodes with no outgoing edges is spread uniformly. Iteration stops
//!   when the L1 change falls below 1e-6 or after 100 rounds. Scores are stored per generation,
//!   scaled so that the mean is 1.
//! - **Personalised ranking.** PageRank with restart to a seed distribution (focus files, query
//!   matches), by power iteration on the subgraph within three steps of the seeds, in both directions
//!   (a focus file's dependencies and dependents are both related), at most 20,000 files and 30 rounds.

use crate::model::{EdgeKind, Tier};
use crate::table::LinkTable;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

/// PageRank damping.
pub const DAMPING: f64 = 0.85;
/// Convergence threshold (L1 change per round).
const TOL: f64 = 1e-6;
/// Most rounds for global PageRank.
const MAX_ROUNDS: u32 = 100;

/// Importance scores of one generation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Importance {
    /// Per file, by file index; mean 1.
    pub file: Vec<f32>,
    /// Per node (files and symbols), by node index; mean 1.
    pub node: Vec<f32>,
    /// The weighted file graph: (from, to, weight), sorted by (from, to).
    pub file_edges: Vec<(u32, u32, f32)>,
    /// Rounds the file and node computations took.
    pub rounds: (u32, u32),
}

fn counts(edges: impl Iterator<Item = (u32, u32)>) -> Vec<(u32, u32, f32)> {
    let mut m: HashMap<(u32, u32), u32> = HashMap::new();
    for (s, d) in edges {
        if s != d {
            *m.entry((s, d)).or_default() += 1;
        }
    }
    let mut v: Vec<(u32, u32, f32)> = m
        .into_iter()
        .map(|((s, d), c)| (s, d, (1.0 + c as f32).ln()))
        .collect();
    v.sort_by_key(|e| (e.0, e.1));
    v
}

/// PageRank over `n` nodes with weighted `edges`; returns scores summing to 1 and the rounds taken.
pub fn pagerank(n: usize, edges: &[(u32, u32, f32)], damping: f64, max_rounds: u32) -> (Vec<f64>, u32) {
    if n == 0 {
        return (Vec::new(), 0);
    }
    let mut out_w = vec![0f64; n];
    for &(s, _, w) in edges {
        out_w[s as usize] += w as f64;
    }
    let mut r = vec![1.0 / n as f64; n];
    let mut next = vec![0f64; n];
    let mut rounds = 0;
    while rounds < max_rounds {
        rounds += 1;
        let dangling: f64 = (0..n).filter(|&i| out_w[i] == 0.0).map(|i| r[i]).sum();
        let base = (1.0 - damping) / n as f64 + damping * dangling / n as f64;
        next.iter_mut().for_each(|x| *x = base);
        for &(s, d, w) in edges {
            let s = s as usize;
            next[d as usize] += damping * r[s] * w as f64 / out_w[s];
        }
        let delta: f64 = r.iter().zip(&next).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut r, &mut next);
        if delta < TOL {
            break;
        }
    }
    (r, rounds)
}

fn is_rank_edge(kind: EdgeKind) -> bool {
    kind.is_use() || kind.is_hierarchy() || kind == EdgeKind::Overrides
}

/// Computes the importance of a table's files and nodes.
pub fn compute(t: &LinkTable) -> Importance {
    let ne = t.edges.src.len();
    let resolved = |i: usize| t.edges.tier[i] >= Tier::Resolved as u8;
    let kind = |i: usize| EdgeKind::ALL[t.edges.kind[i] as usize];
    let node_edges = counts(
        (0..ne)
            .filter(|&i| resolved(i) && is_rank_edge(kind(i)))
            .map(|i| (t.edges.src[i], t.edges.dst[i])),
    );
    let file_edges = counts(
        node_edges
            .iter()
            .map(|&(s, d, _)| (t.nodes.file[s as usize], t.nodes.file[d as usize])),
    );
    let (fr, f_rounds) = pagerank(t.files.len(), &file_edges, DAMPING, MAX_ROUNDS);
    let (nr, n_rounds) = pagerank(t.len(), &node_edges, DAMPING, MAX_ROUNDS);
    let scale = |v: Vec<f64>| -> Vec<f32> {
        let n = v.len() as f64;
        v.into_iter().map(|x| (x * n) as f32).collect()
    };
    Importance {
        file: scale(fr),
        node: scale(nr),
        file_edges,
        rounds: (f_rounds, n_rounds),
    }
}

/// Limits of a personalised ranking.
#[derive(Debug, Clone, Copy)]
pub struct PprLimits {
    /// Steps from the seeds that the subgraph spans.
    pub hops: u32,
    /// Most files in the subgraph.
    pub max_files: usize,
    /// Most power-iteration rounds.
    pub rounds: u32,
}

impl Default for PprLimits {
    fn default() -> Self {
        Self {
            hops: 3,
            max_files: 20_000,
            rounds: 30,
        }
    }
}

/// Personalised PageRank over files, seeded by `seeds` (file index, weight). Returns (file, score) for
/// the files of the bounded subgraph, scores summing to 1, highest first, and whether the subgraph was
/// cut by `max_files`.
pub fn personalized_files(
    imp: &Importance,
    n_files: usize,
    seeds: &[(u32, f64)],
    lim: PprLimits,
) -> (Vec<(u32, f64)>, bool) {
    let seeds: Vec<(u32, f64)> = seeds
        .iter()
        .copied()
        .filter(|(f, w)| (*f as usize) < n_files && *w > 0.0)
        .collect();
    if seeds.is_empty() {
        return (Vec::new(), false);
    }
    // Undirected adjacency over the file graph.
    let mut adj: HashMap<u32, Vec<(u32, f32)>> = HashMap::new();
    for &(s, d, w) in &imp.file_edges {
        adj.entry(s).or_default().push((d, w));
        adj.entry(d).or_default().push((s, w));
    }
    // The bounded subgraph, breadth-first from the seeds.
    let mut local: HashMap<u32, usize> = HashMap::new();
    let mut order: Vec<u32> = Vec::new();
    let mut q: VecDeque<(u32, u32)> = VecDeque::new();
    for &(f, _) in &seeds {
        if let std::collections::hash_map::Entry::Vacant(v) = local.entry(f) {
            v.insert(order.len());
            order.push(f);
            q.push_back((f, 0));
        }
    }
    let mut cut = false;
    while let Some((f, d)) = q.pop_front() {
        if d >= lim.hops {
            continue;
        }
        for &(g, _) in adj.get(&f).map(Vec::as_slice).unwrap_or(&[]) {
            if local.contains_key(&g) {
                continue;
            }
            if order.len() >= lim.max_files {
                cut = true;
                break;
            }
            local.insert(g, order.len());
            order.push(g);
            q.push_back((g, d + 1));
        }
    }
    let n = order.len();
    let mut restart = vec![0f64; n];
    let total: f64 = seeds.iter().map(|s| s.1).sum();
    for &(f, w) in &seeds {
        restart[local[&f]] += w / total;
    }
    let mut out_w = vec![0f64; n];
    let mut edges: Vec<(usize, usize, f64)> = Vec::new();
    for (i, &f) in order.iter().enumerate() {
        for &(g, w) in adj.get(&f).map(Vec::as_slice).unwrap_or(&[]) {
            if let Some(&j) = local.get(&g) {
                edges.push((i, j, w as f64));
                out_w[i] += w as f64;
            }
        }
    }
    let mut r = restart.clone();
    let mut next = vec![0f64; n];
    for _ in 0..lim.rounds {
        let dangling: f64 = (0..n).filter(|&i| out_w[i] == 0.0).map(|i| r[i]).sum();
        for i in 0..n {
            next[i] = (1.0 - DAMPING) * restart[i] + DAMPING * dangling * restart[i];
        }
        for &(i, j, w) in &edges {
            next[j] += DAMPING * r[i] * w / out_w[i];
        }
        let delta: f64 = r.iter().zip(&next).map(|(a, b)| (a - b).abs()).sum();
        std::mem::swap(&mut r, &mut next);
        if delta < TOL {
            break;
        }
    }
    let mut out: Vec<(u32, f64)> = order.into_iter().zip(r).collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    (out, cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pagerank_ranks_the_most_used_node_first_and_sums_to_one() {
        // 0, 1 and 2 use 3; 3 uses 4; 5 is isolated.
        let e = vec![(0, 3, 1.0), (1, 3, 1.0), (2, 3, 1.0), (3, 4, 1.0)];
        let (r, rounds) = pagerank(6, &e, DAMPING, 100);
        assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-6);
        assert!(r[4] > r[0] && r[3] > r[0], "{r:?}");
        assert!((r[0] - r[5]).abs() < 1e-9, "unused nodes share the floor");
        assert!(rounds < 100);
    }

    #[test]
    fn personalised_ranking_favours_the_seed_neighbourhood() {
        let imp = Importance {
            file_edges: vec![(0, 1, 1.0), (1, 2, 1.0), (3, 4, 1.0), (4, 5, 1.0), (5, 3, 1.0)],
            ..Importance::default()
        };
        let (r, cut) = personalized_files(&imp, 6, &[(0, 1.0)], PprLimits::default());
        assert!(!cut);
        let mut files: Vec<u32> = r.iter().map(|x| x.0).collect();
        files.sort();
        assert_eq!(files, [0, 1, 2], "only the seed's component is reached");
        let score = |f: u32| r.iter().find(|x| x.0 == f).unwrap().1;
        assert!(score(0) > score(2), "nearer the seed ranks higher: {r:?}");
        assert!((r.iter().map(|x| x.1).sum::<f64>() - 1.0).abs() < 1e-6);
        let (r, cut) = personalized_files(
            &imp,
            6,
            &[(0, 1.0)],
            PprLimits {
                hops: 1,
                ..PprLimits::default()
            },
        );
        assert_eq!(r.len(), 2);
        assert!(!cut);
        let (r, cut) = personalized_files(
            &imp,
            6,
            &[(3, 1.0)],
            PprLimits {
                max_files: 2,
                ..PprLimits::default()
            },
        );
        assert!(cut && r.len() == 2);
    }
}
