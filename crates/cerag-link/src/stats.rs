//! Graph statistics per generation and regression alarms (BP-21, GRA-083).
//!
//! Every generation stores a small summary of its graph: nodes, edges by kind and tier, the share of
//! edges that are resolved, and the unresolved-reference rate. Indexing compares the summary with the
//! ref's previous generation and raises an alarm when the graph changed far more than the files did:
//! a sign of an indexer regression rather than of the code.

use crate::model::{EdgeKind, Tier};
use crate::table::LinkTable;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The summary of one generation's graph.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Files linked.
    pub files: u64,
    /// Symbols.
    pub symbols: u64,
    /// Edges by kind: (resolved or exact, candidate or inferred).
    pub edges: BTreeMap<String, (u64, u64)>,
    /// References and calls the link step considered.
    pub refs: u64,
    /// Of those, not resolved.
    pub unresolved: u64,
}

impl Summary {
    /// All edges.
    pub fn total_edges(&self) -> u64 {
        self.edges.values().map(|(r, c)| r + c).sum()
    }

    /// Share of edges that are resolved.
    pub fn resolved_share(&self) -> f64 {
        let t = self.total_edges();
        if t == 0 {
            return 0.0;
        }
        self.edges.values().map(|(r, _)| r).sum::<u64>() as f64 / t as f64
    }

    /// Share of references that were not resolved.
    pub fn unresolved_rate(&self) -> f64 {
        if self.refs == 0 {
            0.0
        } else {
            self.unresolved as f64 / self.refs as f64
        }
    }
}

/// The summary of a table.
pub fn summary(t: &LinkTable) -> Summary {
    let mut edges: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for i in 0..t.edges.src.len() {
        let kind = EdgeKind::ALL[t.edges.kind[i] as usize].name().to_string();
        let e = edges.entry(kind).or_default();
        if t.edges.tier[i] >= Tier::Resolved as u8 {
            e.0 += 1;
        } else {
            e.1 += 1;
        }
    }
    Summary {
        files: t.stats.files as u64,
        symbols: t.stats.symbols as u64,
        edges,
        refs: t.stats.refs as u64,
        unresolved: t.stats.refs_unresolved as u64,
    }
}

/// Thresholds for alarms.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// Smallest graph (edges) that is compared; tiny graphs swing by nature.
    pub min_edges: u64,
    /// Relative change of edges per file.
    pub per_file: f64,
    /// Change of the resolved share, in points.
    pub resolved_points: f64,
    /// Change of the unresolved rate, in points.
    pub unresolved_points: f64,
    /// Relative drop of one edge kind.
    pub kind_drop: f64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            min_edges: 1_000,
            per_file: 0.25,
            resolved_points: 0.10,
            unresolved_points: 0.10,
            kind_drop: 0.5,
        }
    }
}

/// Alarms for a change from `prev` to `cur`, CERAG's text.
pub fn alarms(prev: &Summary, cur: &Summary, th: &Thresholds) -> Vec<String> {
    let mut out = Vec::new();
    if prev.total_edges() < th.min_edges || prev.files == 0 || cur.files == 0 {
        return out;
    }
    let per = |s: &Summary| s.total_edges() as f64 / s.files as f64;
    let (a, b) = (per(prev), per(cur));
    if a > 0.0 && ((b - a) / a).abs() > th.per_file {
        out.push(format!(
            "edges per file changed from {a:.1} to {b:.1} ({:+.0}%) while files went from {} to {}",
            (b - a) / a * 100.0,
            prev.files,
            cur.files
        ));
    }
    let (ra, rb) = (prev.resolved_share(), cur.resolved_share());
    if (rb - ra).abs() > th.resolved_points {
        out.push(format!(
            "the resolved share of edges changed from {:.1}% to {:.1}%",
            ra * 100.0,
            rb * 100.0
        ));
    }
    let (ua, ub) = (prev.unresolved_rate(), cur.unresolved_rate());
    if (ub - ua).abs() > th.unresolved_points {
        out.push(format!(
            "the unresolved-reference rate changed from {:.1}% to {:.1}%",
            ua * 100.0,
            ub * 100.0
        ));
    }
    let scale = cur.files as f64 / prev.files as f64;
    for (kind, (r, c)) in &prev.edges {
        let before = (r + c) as f64;
        if before < 100.0 {
            continue;
        }
        let after = cur.edges.get(kind).map(|(r, c)| (r + c) as f64).unwrap_or(0.0);
        if after < before * scale * (1.0 - th.kind_drop) {
            out.push(format!("{kind} edges dropped from {before:.0} to {after:.0}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(files: u64, calls: (u64, u64), refs: (u64, u64), unresolved: u64) -> Summary {
        Summary {
            files,
            symbols: files * 10,
            edges: BTreeMap::from([("CALLS".into(), calls), ("REFERENCES".into(), refs)]),
            refs: 1_000,
            unresolved,
        }
    }

    #[test]
    fn steady_graphs_raise_nothing_and_regressions_do() {
        let th = Thresholds::default();
        let a = s(100, (800, 200), (1_500, 500), 100);
        assert!(alarms(&a, &s(102, (810, 205), (1_520, 505), 105), &th).is_empty());
        // Twice the files, twice the edges: not an alarm.
        assert!(alarms(&a, &s(200, (1_600, 400), (3_000, 1_000), 100), &th).is_empty());
        // Calls collapse and resolution falls: alarms name both.
        let b = s(100, (100, 50), (1_500, 1_500), 400);
        let al = alarms(&a, &b, &th);
        assert!(al.iter().any(|x| x.starts_with("CALLS edges dropped")), "{al:?}");
        assert!(al.iter().any(|x| x.contains("resolved share")), "{al:?}");
        assert!(
            al.iter().any(|x| x.contains("unresolved-reference rate")),
            "{al:?}"
        );
        // Small graphs are not compared.
        assert!(alarms(&s(3, (10, 0), (10, 0), 0), &s(3, (0, 0), (0, 0), 0), &th).is_empty());
    }
}
