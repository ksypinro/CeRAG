//! Bounded traversal (GRA-036): callers and callees to depth k, the reverse-reference closure, the
//! type-hierarchy closure, the shortest path between two symbols, and a neighbourhood summary. Every
//! operation is bounded by depth, node count and time, and says when it was truncated.

use crate::model::{EdgeKind, NodeKind, Tier};
use crate::table::LinkTable;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::{Duration, Instant};

/// Bounds for a traversal.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Maximum depth.
    pub depth: u32,
    /// Maximum nodes returned.
    pub nodes: usize,
    /// Maximum time.
    pub time: Duration,
    /// Weakest tier followed (GRA-011).
    pub min_tier: Tier,
    /// Include lower-tier alternatives at exact occurrences.
    pub show_hidden: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            depth: 3,
            nodes: 500,
            time: Duration::from_millis(500),
            min_tier: Tier::Candidate,
            show_hidden: false,
        }
    }
}

/// Direction of travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Along edges.
    Out,
    /// Against edges.
    In,
}

/// A node reached, with how.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reached {
    /// Node.
    pub node: u32,
    /// Depth from the start.
    pub depth: u32,
    /// The edge it was reached by.
    pub via: u32,
    /// The weakest tier on the path from the start.
    pub tier: Tier,
}

/// A traversal result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Traversal {
    /// Nodes reached, in breadth-first order (not including the start).
    pub reached: Vec<Reached>,
    /// Why it stopped early: `depth`, `nodes` or `time`.
    pub truncated: Option<&'static str>,
}

/// Breadth-first over edges of `kinds` in direction `dir`.
pub fn bfs(t: &LinkTable, start: &[u32], kinds: &[EdgeKind], dir: Direction, lim: Limits) -> Traversal {
    let deadline = Instant::now() + lim.time;
    let mut seen: HashMap<u32, ()> = start.iter().map(|&s| (s, ())).collect();
    let mut queue: VecDeque<(u32, u32, Tier)> = start.iter().map(|&s| (s, 0, Tier::Exact)).collect();
    let mut reached = Vec::new();
    let mut truncated = None;
    while let Some((n, d, tier)) = queue.pop_front() {
        if Instant::now() > deadline {
            truncated = Some("time");
            break;
        }
        let mut edges: Vec<_> = match dir {
            Direction::Out => t.out_edges_with_hidden(n, lim.show_hidden).collect(),
            Direction::In => t.in_edges_with_hidden(n, lim.show_hidden).collect(),
        };
        if edges.iter().any(|e| e.tier == Tier::Exact) {
            edges.sort_by_key(|e| e.tier != Tier::Exact);
        }
        for e in edges {
            if !kinds.contains(&e.kind) || e.tier < lim.min_tier {
                continue;
            }
            let next = if dir == Direction::Out { e.dst } else { e.src };
            if seen.contains_key(&next) {
                continue;
            }
            if d + 1 > lim.depth {
                truncated.get_or_insert("depth");
                continue;
            }
            if reached.len() >= lim.nodes {
                truncated = Some("nodes");
                return Traversal { reached, truncated };
            }
            seen.insert(next, ());
            let tr = tier.min(e.tier);
            reached.push(Reached {
                node: next,
                depth: d + 1,
                via: e.id,
                tier: tr,
            });
            queue.push_back((next, d + 1, tr));
        }
    }
    Traversal { reached, truncated }
}

const CALLS: [EdgeKind; 2] = [EdgeKind::Calls, EdgeKind::Instantiates];
const USES: [EdgeKind; 4] = [
    EdgeKind::References,
    EdgeKind::Calls,
    EdgeKind::Instantiates,
    EdgeKind::Imports,
];
const HIERARCHY: [EdgeKind; 2] = [EdgeKind::Extends, EdgeKind::Implements];

/// What `n` calls, to depth k.
pub fn callees(t: &LinkTable, n: u32, lim: Limits) -> Traversal {
    bfs(t, &[n], &CALLS, Direction::Out, lim)
}

/// What calls `n`, to depth k.
pub fn callers(t: &LinkTable, n: u32, lim: Limits) -> Traversal {
    bfs(t, &[n], &CALLS, Direction::In, lim)
}

/// Everything that uses `n`, transitively: the reverse-reference closure (the basis of impact).
pub fn reverse_references(t: &LinkTable, n: u32, lim: Limits) -> Traversal {
    bfs(t, &[n], &USES, Direction::In, lim)
}

/// Supertypes (`up`) or subtypes of a type, transitively.
pub fn hierarchy(t: &LinkTable, n: u32, up: bool, lim: Limits) -> Traversal {
    let dir = if up { Direction::Out } else { Direction::In };
    bfs(t, &[n], &HIERARCHY, dir, lim)
}

/// The shortest path of use, call and hierarchy edges from `a` to `b`, as edge indices.
pub fn shortest_path(t: &LinkTable, a: u32, b: u32, lim: Limits) -> (Option<Vec<u32>>, Option<&'static str>) {
    let kinds: Vec<EdgeKind> = USES.iter().chain(HIERARCHY.iter()).copied().collect();
    let tr = bfs(t, &[a], &kinds, Direction::Out, lim);
    let by_node: HashMap<u32, &Reached> = tr.reached.iter().map(|r| (r.node, r)).collect();
    let Some(mut cur) = by_node.get(&b).copied() else {
        return (None, tr.truncated);
    };
    let mut path = vec![cur.via];
    loop {
        let e = t.edge(cur.via);
        if e.src == a {
            break;
        }
        match by_node.get(&e.src) {
            Some(r) => {
                path.push(r.via);
                cur = r;
            }
            None => break,
        }
    }
    path.reverse();
    (Some(path), None)
}

/// Counts of a node's edges by direction and kind, and its most connected neighbours.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Neighbourhood {
    /// Outgoing edges by kind.
    pub out: BTreeMap<&'static str, u32>,
    /// Incoming edges by kind.
    pub inc: BTreeMap<&'static str, u32>,
    /// Up to 10 neighbours, most edges first.
    pub top: Vec<(u32, u32)>,
}

/// A neighbourhood summary.
pub fn neighbourhood(t: &LinkTable, n: u32) -> Neighbourhood {
    let mut s = Neighbourhood::default();
    let mut counts: HashMap<u32, u32> = HashMap::new();
    for e in t.out_edges(n) {
        *s.out.entry(e.kind.name()).or_default() += 1;
        *counts.entry(e.dst).or_default() += 1;
    }
    for e in t.in_edges(n) {
        *s.inc.entry(e.kind.name()).or_default() += 1;
        *counts.entry(e.src).or_default() += 1;
    }
    let mut top: Vec<(u32, u32)> = counts.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    top.truncate(10);
    s.top = top;
    s
}

/// Import cycles between files (GRA-030): strongly connected components of more than one file over
/// file-to-file `IMPORTS` edges, each sorted, largest first, at most 100.
pub fn import_cycles(t: &LinkTable) -> Vec<Vec<u32>> {
    let files: Vec<u32> = (0..t.len() as u32)
        .filter(|&n| t.node_kind(n) == NodeKind::File)
        .collect();
    let succ = |n: u32| -> Vec<u32> {
        t.out_edges(n)
            .filter(|e| e.kind == EdgeKind::Imports && t.node_kind(e.dst) == NodeKind::File && e.dst != n)
            .map(|e| e.dst)
            .collect()
    };
    // Tarjan, iterative.
    let mut index: HashMap<u32, u32> = HashMap::new();
    let mut low: HashMap<u32, u32> = HashMap::new();
    let mut on: HashMap<u32, bool> = HashMap::new();
    let mut stack: Vec<u32> = Vec::new();
    let mut next = 0u32;
    let mut out = Vec::new();
    for &root in &files {
        if index.contains_key(&root) {
            continue;
        }
        let mut work: Vec<(u32, Vec<u32>, usize)> = vec![(root, succ(root), 0)];
        index.insert(root, next);
        low.insert(root, next);
        next += 1;
        stack.push(root);
        on.insert(root, true);
        while let Some((v, succs, i)) = work.last_mut() {
            let v = *v;
            if *i < succs.len() {
                let w = succs[*i];
                *i += 1;
                if let std::collections::hash_map::Entry::Vacant(slot) = index.entry(w) {
                    slot.insert(next);
                    low.insert(w, next);
                    next += 1;
                    stack.push(w);
                    on.insert(w, true);
                    work.push((w, succ(w), 0));
                } else if on.get(&w).copied().unwrap_or(false) {
                    let lw = index[&w].min(low[&v]);
                    low.insert(v, lw);
                }
            } else {
                work.pop();
                if let Some((u, _, _)) = work.last() {
                    let lu = low[u].min(low[&v]);
                    low.insert(*u, lu);
                }
                if low[&v] == index[&v] {
                    let mut comp = Vec::new();
                    while let Some(w) = stack.pop() {
                        on.insert(w, false);
                        comp.push(w);
                        if w == v {
                            break;
                        }
                    }
                    if comp.len() > 1 {
                        comp.sort();
                        out.push(comp);
                    }
                }
            }
        }
    }
    out.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    out.truncate(100);
    out
}
