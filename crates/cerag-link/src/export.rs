//! Subgraph export (GRA-096): a bounded neighbourhood of the graph with node text, in a documented
//! format (`cerag-subgraph/1`, `docs/graph-inference.md`), so that graph-conditioned models can be
//! evaluated without a change to the core.
//!
//! The export walks breadth-first from seed nodes along the chosen edge kinds, in both directions,
//! keeping edges at or above a minimum tier, up to a depth and a node budget. Nodes are numbered in
//! the order they are reached; every edge keeps its tier, rule and evidence, so a consumer can filter
//! guesses out again.

use crate::model::{EdgeKind, NodeKind, Tier};
use crate::table::LinkTable;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, VecDeque};

/// Format name and version.
pub const FORMAT: &str = "cerag-subgraph/1";
/// Most nodes in one export.
pub const MAX_NODES: usize = 2_000;
/// Most edges in one export.
pub const MAX_EDGES: usize = 20_000;

/// What to export.
#[derive(Debug, Clone)]
pub struct Options {
    /// Hops from the seeds.
    pub depth: u32,
    /// Node budget (capped at [`MAX_NODES`]).
    pub max_nodes: usize,
    /// Weakest tier kept.
    pub min_tier: Tier,
    /// Edge kinds walked and exported; empty: every kind except `CONTAINS` and `DEFINES`.
    pub kinds: Vec<EdgeKind>,
    /// Text kept per node, in bytes.
    pub text_bytes: usize,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            depth: 2,
            max_nodes: 200,
            min_tier: Tier::Resolved,
            kinds: Vec::new(),
            text_bytes: 2_000,
        }
    }
}

/// An exported node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// Index in this export.
    pub id: u32,
    /// Stable graph key.
    pub key: String,
    /// `file` or the symbol kind.
    pub kind: String,
    /// Qualified name, or the path for a file.
    pub name: String,
    /// Repository-relative path.
    pub path: String,
    /// 1-based line of the definition; 0 for a file.
    pub line: u32,
    /// Hops from the nearest seed.
    pub hops: u32,
    /// Source text: the definition's lines, or the file's head; cut at the byte budget.
    pub text: Option<String>,
}

/// An exported edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    /// Source node id.
    pub src: u32,
    /// Destination node id.
    pub dst: u32,
    /// `CALLS`, `IMPORTS`, ...
    pub kind: String,
    /// `exact`, `resolved`, `candidate` or `inferred`.
    pub tier: String,
    /// The rule that produced it.
    pub rule: String,
    /// Evidence path.
    pub path: String,
    /// Evidence line.
    pub line: u32,
}

/// A bounded subgraph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subgraph {
    /// [`FORMAT`].
    pub format: String,
    /// Seed node ids (`0..seeds`).
    pub seeds: Vec<u32>,
    /// Depth walked.
    pub depth: u32,
    /// Weakest tier kept.
    pub min_tier: String,
    /// Nodes, by id.
    pub nodes: Vec<Node>,
    /// Edges between exported nodes.
    pub edges: Vec<Edge>,
    /// Whether a budget stopped the walk.
    pub truncated: bool,
}

fn kind_name(t: &LinkTable, n: u32) -> String {
    match t.node_kind(n) {
        NodeKind::File => "file".into(),
        NodeKind::Symbol(k) => format!("{k:?}").to_lowercase(),
    }
}

fn walked(opts: &Options, kind: EdgeKind) -> bool {
    if opts.kinds.is_empty() {
        !matches!(kind, EdgeKind::Contains | EdgeKind::Defines)
    } else {
        opts.kinds.contains(&kind)
    }
}

/// Export the neighbourhood of `seeds`. `text` returns a node's source text (it is cut to the byte
/// budget here).
pub fn export(
    t: &LinkTable,
    seeds: &[u32],
    opts: &Options,
    mut text: impl FnMut(u32) -> Option<String>,
) -> Subgraph {
    let budget = opts.max_nodes.clamp(1, MAX_NODES);
    let mut id: HashMap<u32, u32> = HashMap::new();
    let mut order: Vec<(u32, u32)> = Vec::new();
    let mut queue = VecDeque::new();
    let mut truncated = false;
    for &s in seeds {
        if (s as usize) < t.len() && !id.contains_key(&s) && order.len() < budget {
            id.insert(s, order.len() as u32);
            order.push((s, 0));
            queue.push_back((s, 0));
        }
    }
    let seed_count = order.len() as u32;
    while let Some((n, d)) = queue.pop_front() {
        if d >= opts.depth {
            continue;
        }
        let mut next: BTreeSet<u32> = BTreeSet::new();
        for e in t.out_edges(n).chain(t.in_edges(n)) {
            if e.tier >= opts.min_tier && walked(opts, e.kind) {
                next.insert(if e.src == n { e.dst } else { e.src });
            }
        }
        for m in next {
            if id.contains_key(&m) {
                continue;
            }
            if order.len() >= budget {
                truncated = true;
                break;
            }
            id.insert(m, order.len() as u32);
            order.push((m, d + 1));
            queue.push_back((m, d + 1));
        }
    }
    let mut edges = Vec::new();
    let mut seen = BTreeSet::new();
    for &(n, _) in &order {
        for e in t.out_edges(n) {
            if e.tier < opts.min_tier || !walked(opts, e.kind) {
                continue;
            }
            let Some(&dst) = id.get(&e.dst) else { continue };
            if !seen.insert(e.id) {
                continue;
            }
            if edges.len() >= MAX_EDGES {
                truncated = true;
                break;
            }
            edges.push(Edge {
                src: id[&n],
                dst,
                kind: e.kind.name().into(),
                tier: e.tier.name().into(),
                rule: e.rule.name(),
                path: t.files.get(e.file as usize).cloned().unwrap_or_default(),
                line: e.line,
            });
        }
    }
    let nodes = order
        .iter()
        .map(|&(n, hops)| {
            let is_file = (n as usize) < t.files.len();
            Node {
                id: id[&n],
                key: t.nodes.key[n as usize].clone(),
                kind: kind_name(t, n),
                name: if is_file {
                    t.files[n as usize].clone()
                } else {
                    t.nodes.qualified[n as usize].clone()
                },
                path: t.node_path(n).to_string(),
                line: if is_file { 0 } else { t.nodes.line[n as usize] },
                hops,
                text: text(n).map(|s| cut(&s, opts.text_bytes)),
            }
        })
        .collect();
    Subgraph {
        format: FORMAT.into(),
        seeds: (0..seed_count).collect(),
        depth: opts.depth,
        min_tier: opts.min_tier.name().into(),
        nodes,
        edges,
        truncated,
    }
}

fn cut(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn text_is_cut_on_a_character_boundary() {
        assert_eq!(super::cut("héllo", 2), "h");
        assert_eq!(super::cut("abc", 10), "abc");
    }
}
