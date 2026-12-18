//! Module communities (GRA-093): architectural modules found in the graph, where the directory tree
//! does not show them.
//!
//! Communities are computed from existing edges only; no model extracts entities or relations, because
//! code structure is already explicit. Files are the nodes. Two files are linked by the `resolved` and
//! `exact` uses between them (imports, calls, instantiations, references, type hierarchy), weighted by
//! the number of such edges; candidate and inferred edges are left out, so a guess never shapes a
//! module. Communities are found by Louvain modularity optimisation (local moves, then aggregation,
//! repeated), visiting nodes in a fixed order so that the result is deterministic.

use crate::model::{EdgeKind, NodeKind, Tier};
use crate::table::LinkTable;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Passes of local moves and aggregation, at most.
const LEVELS: usize = 10;
/// Local-move rounds per level, at most.
const ROUNDS: usize = 50;

/// A community of files.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Community {
    /// 1-based, largest first.
    pub id: u32,
    /// Files, in path order.
    pub files: Vec<String>,
    /// The longest directory prefix all files share (`.` for none).
    pub common_prefix: String,
    /// The directory holding most of its files.
    pub main_directory: String,
    /// Share of its files in `main_directory`: 1.0 when the directory tree already shows the module.
    pub directory_purity: f64,
    /// Directories its files are in.
    pub directories: usize,
    /// Edge weight inside the community over all edge weight touching it.
    pub cohesion: f64,
}

/// The communities of a graph.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Communities {
    /// Communities of two or more files, largest first.
    pub communities: Vec<Community>,
    /// Files with no resolved use to or from another file.
    pub isolated: usize,
    /// Newman modularity of the partition, over linked files.
    pub modularity: f64,
    /// Communities whose files span directories the tree does not group (purity below 0.8 with three
    /// or more directories): where the graph shows a module the directory tree does not.
    pub cross_directory: Vec<u32>,
}

fn counts(kind: EdgeKind) -> bool {
    matches!(
        kind,
        EdgeKind::Imports
            | EdgeKind::Calls
            | EdgeKind::Instantiates
            | EdgeKind::References
            | EdgeKind::Extends
            | EdgeKind::Implements
    )
}

/// The weighted, undirected file graph of resolved and exact uses between different files.
pub fn file_graph(t: &LinkTable) -> BTreeMap<(u32, u32), f64> {
    let file_of = |n: u32| -> u32 {
        if (n as usize) < t.files.len() {
            n
        } else {
            t.nodes.file[n as usize]
        }
    };
    let mut w = BTreeMap::new();
    for e in 0..t.edges.src.len() as u32 {
        let v = t.edge(e);
        if !counts(v.kind) || v.tier < Tier::Resolved {
            continue;
        }
        let (a, b) = (file_of(v.src), file_of(v.dst));
        if a != b {
            *w.entry((a.min(b), a.max(b))).or_insert(0.0) += 1.0;
        }
    }
    w
}

/// Louvain over `n` nodes and undirected weighted `edges`: a community label per node.
pub fn louvain(n: usize, edges: &[(u32, u32, f64)]) -> Vec<u32> {
    let mut label: Vec<u32> = (0..n as u32).collect();
    let mut graph: Vec<(u32, u32, f64)> = edges.to_vec();
    let mut size = n;
    for _ in 0..LEVELS {
        let (part, moved) = local_moves(size, &graph);
        if !moved {
            break;
        }
        // Renumber communities densely, in order of first appearance.
        let mut dense: HashMap<u32, u32> = HashMap::new();
        for &c in &part {
            let next = dense.len() as u32;
            dense.entry(c).or_insert(next);
        }
        for l in label.iter_mut() {
            *l = dense[&part[*l as usize]];
        }
        let mut agg: BTreeMap<(u32, u32), f64> = BTreeMap::new();
        for &(a, b, wt) in &graph {
            let (ca, cb) = (dense[&part[a as usize]], dense[&part[b as usize]]);
            *agg.entry((ca.min(cb), ca.max(cb))).or_insert(0.0) += wt;
        }
        graph = agg.into_iter().map(|((a, b), wt)| (a, b, wt)).collect();
        size = dense.len();
    }
    label
}

/// One level of local moves; returns the partition and whether any node moved.
fn local_moves(n: usize, edges: &[(u32, u32, f64)]) -> (Vec<u32>, bool) {
    let mut adj: Vec<Vec<(u32, f64)>> = vec![Vec::new(); n];
    let mut degree = vec![0.0; n];
    let mut total = 0.0;
    for &(a, b, w) in edges {
        if a == b {
            // A self-loop from aggregation: inside weight counted twice in the degree.
            degree[a as usize] += 2.0 * w;
            total += w;
            continue;
        }
        adj[a as usize].push((b, w));
        adj[b as usize].push((a, w));
        degree[a as usize] += w;
        degree[b as usize] += w;
        total += w;
    }
    let mut community: Vec<u32> = (0..n as u32).collect();
    if total == 0.0 {
        return (community, false);
    }
    let m2 = 2.0 * total;
    let mut tot: Vec<f64> = degree.clone();
    let mut any = false;
    for _ in 0..ROUNDS {
        let mut moved = false;
        for i in 0..n {
            let ci = community[i];
            let ki = degree[i];
            let mut links: BTreeMap<u32, f64> = BTreeMap::new();
            for &(j, w) in &adj[i] {
                *links.entry(community[j as usize]).or_insert(0.0) += w;
            }
            tot[ci as usize] -= ki;
            let gain = |c: u32, k_in: f64| k_in - tot[c as usize] * ki / m2;
            let mut best = ci;
            let mut best_gain = gain(ci, links.get(&ci).copied().unwrap_or(0.0));
            for (&c, &k_in) in &links {
                let g = gain(c, k_in);
                if g > best_gain + 1e-12 {
                    best = c;
                    best_gain = g;
                }
            }
            tot[best as usize] += ki;
            if best != ci {
                community[i] = best;
                moved = true;
                any = true;
            }
        }
        if !moved {
            break;
        }
    }
    (community, any)
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or(".", |(d, _)| d)
}

fn common_prefix(paths: &[&str]) -> String {
    let dirs: Vec<Vec<&str>> = paths.iter().map(|p| dir_of(p).split('/').collect()).collect();
    let Some(first) = dirs.first() else {
        return ".".into();
    };
    let mut n = first.len();
    for d in &dirs[1..] {
        n = n.min(first.iter().zip(d).take_while(|(a, b)| a == b).count());
    }
    if n == 0 || first[0] == "." {
        ".".into()
    } else {
        first[..n].join("/")
    }
}

/// The communities of a link table (GRA-093).
pub fn communities(t: &LinkTable) -> Communities {
    let graph = file_graph(t);
    let mut ids: BTreeMap<u32, u32> = BTreeMap::new();
    for &(a, b) in graph.keys() {
        for f in [a, b] {
            let next = ids.len() as u32;
            ids.entry(f).or_insert(next);
        }
    }
    let mut files: Vec<u32> = vec![0; ids.len()];
    for (&f, &i) in &ids {
        files[i as usize] = f;
    }
    let edges: Vec<(u32, u32, f64)> = graph.iter().map(|(&(a, b), &w)| (ids[&a], ids[&b], w)).collect();
    let labels = louvain(files.len(), &edges);
    // Modularity of the final partition.
    let total: f64 = edges.iter().map(|e| e.2).sum();
    let mut degree = vec![0.0; files.len()];
    for &(a, b, w) in &edges {
        degree[a as usize] += w;
        degree[b as usize] += w;
    }
    let mut inside: HashMap<u32, f64> = HashMap::new();
    let mut touching: HashMap<u32, f64> = HashMap::new();
    for &(a, b, w) in &edges {
        let (ca, cb) = (labels[a as usize], labels[b as usize]);
        if ca == cb {
            *inside.entry(ca).or_insert(0.0) += w;
        }
        *touching.entry(ca).or_insert(0.0) += w;
        if ca != cb {
            *touching.entry(cb).or_insert(0.0) += w;
        }
    }
    let mut deg_of: HashMap<u32, f64> = HashMap::new();
    for (i, d) in degree.iter().enumerate() {
        *deg_of.entry(labels[i]).or_insert(0.0) += d;
    }
    let modularity = if total > 0.0 {
        deg_of
            .iter()
            .map(|(c, d)| inside.get(c).copied().unwrap_or(0.0) / total - (d / (2.0 * total)).powi(2))
            .sum()
    } else {
        0.0
    };
    let mut groups: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
    for (i, &f) in files.iter().enumerate() {
        groups
            .entry(labels[i])
            .or_default()
            .push(t.files[f as usize].as_str());
    }
    let mut list: Vec<(u32, Vec<&str>)> = groups.into_iter().filter(|(_, v)| v.len() >= 2).collect();
    list.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::new();
    let mut cross = Vec::new();
    for (i, (label, mut paths)) in list.into_iter().enumerate() {
        paths.sort_unstable();
        let mut by_dir: BTreeMap<&str, usize> = BTreeMap::new();
        for p in &paths {
            *by_dir.entry(dir_of(p)).or_insert(0) += 1;
        }
        let (main, most) = by_dir
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
            .map(|(d, n)| (d.to_string(), *n))
            .unwrap_or_default();
        let purity = most as f64 / paths.len() as f64;
        let id = i as u32 + 1;
        if purity < 0.8 && by_dir.len() >= 3 {
            cross.push(id);
        }
        let touch = touching.get(&label).copied().unwrap_or(0.0);
        out.push(Community {
            id,
            common_prefix: common_prefix(&paths),
            main_directory: main,
            directory_purity: purity,
            directories: by_dir.len(),
            cohesion: if touch > 0.0 {
                inside.get(&label).copied().unwrap_or(0.0) / touch
            } else {
                0.0
            },
            files: paths.into_iter().map(String::from).collect(),
        });
    }
    let linked = files.len();
    let code_files = (0..t.files.len() as u32)
        .filter(|&f| (f as usize) < t.files.len() && t.node_kind(f) == NodeKind::File)
        .filter(|&f| t.out_edges(f).next().is_some() || t.in_edges(f).next().is_some())
        .count();
    Communities {
        communities: out,
        isolated: code_files.saturating_sub(linked),
        modularity,
        cross_directory: cross,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn louvain_separates_two_cliques_joined_by_one_edge() {
        // Two 4-cliques (0..4 and 4..8) and one bridge.
        let mut e = Vec::new();
        for g in [0u32, 4] {
            for a in g..g + 4 {
                for b in a + 1..g + 4 {
                    e.push((a, b, 1.0));
                }
            }
        }
        e.push((3, 4, 1.0));
        let l = louvain(8, &e);
        assert!(l[..4].iter().all(|&x| x == l[0]));
        assert!(l[4..].iter().all(|&x| x == l[4]));
        assert_ne!(l[0], l[4]);
        assert_eq!(louvain(8, &e), l, "deterministic");
    }

    #[test]
    fn prefixes_and_directories() {
        assert_eq!(common_prefix(&["a/b/x.rs", "a/b/c/y.rs"]), "a/b");
        assert_eq!(common_prefix(&["a/x.rs", "b/y.rs"]), ".");
        assert_eq!(common_prefix(&["x.rs"]), ".");
        assert_eq!(dir_of("x.rs"), ".");
    }

    #[test]
    fn no_edges_no_communities() {
        assert_eq!(louvain(3, &[]), vec![0, 1, 2]);
    }
}
