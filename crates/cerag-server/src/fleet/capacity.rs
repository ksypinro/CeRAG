//! The capacity model (BP-26, NFR-003, NFR-020, NFR-021, NFR-023).
//!
//! From a workload (repositories, files, peak queries) and what one node was measured to do, how many
//! query nodes a fleet needs and how much memory, disk and object storage. The node count is the
//! largest of four needs:
//! - **throughput**: twice the peak rate (the load-test margin) at the target utilisation;
//! - **memory**: the hot set's decoded shards, replicated;
//! - **disk**: the warm set's segments, replicated;
//! - **replication**: at least as many nodes as replicas (NFR-033).
//!
//! The measured inputs come from the load tests (`crates/cerag-server/tests/fleet.rs`); the defaults
//! are those measurements on the development machine.

use serde::{Deserialize, Serialize};

/// What the fleet serves.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Workload {
    /// Repositories.
    pub repos: u64,
    /// Files across all repositories' default branches.
    pub files: u64,
    /// Peak queries per second.
    pub peak_qps: f64,
    /// Share of files in hot repositories (kept in memory).
    pub hot_share: f64,
    /// Share of files in warm repositories (kept on disk); the rest is served cold.
    pub warm_share: f64,
}

impl Default for Workload {
    fn default() -> Self {
        Self {
            repos: 1_000,
            files: 5_000_000,
            peak_qps: 200.0,
            hot_share: 0.1,
            warm_share: 0.4,
        }
    }
}

/// What one node does, measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NodeProfile {
    /// Mixed queries per second one node sustains within the latency objectives, warm.
    pub qps: f64,
    /// Sealed (compressed) lexical and graph bytes per file.
    pub segment_bytes_per_file: f64,
    /// Decoded bytes in memory per sealed byte.
    pub decoded_factor: f64,
    /// Memory for shards per node, bytes.
    pub memory_bytes: u64,
    /// NVMe for the cold tier per node, bytes.
    pub disk_bytes: u64,
}

impl Default for NodeProfile {
    fn default() -> Self {
        Self {
            qps: 100.0,
            segment_bytes_per_file: 600.0,
            decoded_factor: 4.0,
            memory_bytes: 32 << 30,
            disk_bytes: 1 << 40,
        }
    }
}

/// The plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    /// Query nodes.
    pub nodes: u64,
    /// Which need set it: `throughput`, `memory`, `disk` or `replication`.
    pub bound_by: String,
    /// Nodes each need asks for.
    pub by_need: Vec<(String, u64)>,
    /// Object storage, bytes (one copy; the store replicates).
    pub object_bytes: u64,
    /// Memory used per node, bytes.
    pub memory_per_node: u64,
    /// Disk used per node, bytes.
    pub disk_per_node: u64,
}

/// Plans a fleet. `replicas` copies of each unit; `utilisation` is the target share of a node's
/// measured throughput (0.6 leaves room for failover and bursts).
pub fn plan(w: &Workload, n: &NodeProfile, replicas: u64, utilisation: f64) -> Plan {
    let replicas = replicas.max(1);
    let sealed = w.files as f64 * n.segment_bytes_per_file;
    let hot_mem = sealed * w.hot_share * n.decoded_factor * replicas as f64;
    let warm_disk = sealed * (w.hot_share + w.warm_share) * replicas as f64;
    let ceil = |x: f64| x.ceil().max(0.0) as u64;
    let needs = vec![
        (
            "throughput".to_string(),
            ceil(2.0 * w.peak_qps / (n.qps * utilisation.clamp(0.05, 1.0))),
        ),
        ("memory".to_string(), ceil(hot_mem / n.memory_bytes.max(1) as f64)),
        ("disk".to_string(), ceil(warm_disk / n.disk_bytes.max(1) as f64)),
        ("replication".to_string(), replicas),
    ];
    let (bound_by, nodes) = needs
        .iter()
        .max_by_key(|(_, k)| *k)
        .cloned()
        .unwrap_or(("replication".into(), replicas));
    let nodes = nodes.max(1);
    Plan {
        bound_by,
        by_need: needs,
        object_bytes: sealed as u64,
        memory_per_node: (hot_mem / nodes as f64) as u64,
        disk_per_node: (warm_disk / nodes as f64) as u64,
        nodes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_largest_need_sets_the_node_count() {
        let p = plan(&Workload::default(), &NodeProfile::default(), 2, 0.6);
        // 2 × 200 qps at 60% of 100 qps per node: 7 nodes.
        assert_eq!(p.by_need[0], ("throughput".to_string(), 7));
        assert_eq!(p.nodes, 7);
        assert_eq!(p.bound_by, "throughput");
        // A memory-heavy workload: everything hot.
        let w = Workload {
            files: 200_000_000,
            hot_share: 1.0,
            ..Default::default()
        };
        let p = plan(&w, &NodeProfile::default(), 2, 0.6);
        assert_eq!(p.bound_by, "memory");
        assert!(p.memory_per_node <= 32 << 30);
        // A tiny fleet still has its replicas.
        let w = Workload {
            repos: 1,
            files: 10,
            peak_qps: 1.0,
            ..Default::default()
        };
        assert_eq!(plan(&w, &NodeProfile::default(), 3, 0.6).nodes, 3);
    }
}
