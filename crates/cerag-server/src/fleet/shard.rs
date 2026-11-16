//! Shards and their placement on query nodes (BP-26, INC-043, NFR-033).
//!
//! A generation's lexical layer is already split by path range: its shards hold up to
//! [`cerag_lexical::index::SHARD_DOCS`] files each, in path order. A **unit** is one such shard. Small
//! repositories (at most `split_above` shards) are placed as a whole, so one node answers for them; a
//! larger repository's shards are placed one by one, spreading a monorepo over the fleet.
//!
//! Placement is rendezvous hashing: each node scores a placement key by
//! `BLAKE3(node, key)`, and the `replicas` highest-scoring nodes own it, the first being the primary.
//! Adding or removing a node moves only the keys it wins or held. Every unit has `replicas` owners, so
//! a node failure leaves a replica to answer (NFR-033).

use cerag_catalog::{CatalogStore, GenerationRecord};
use serde::{Deserialize, Serialize};

/// One lexical shard of a generation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Unit {
    /// Repository.
    pub repo: String,
    /// Generation.
    pub generation: String,
    /// The commit the generation indexes.
    pub commit: String,
    /// Position in the generation's lexical layer (path order).
    pub index: u32,
    /// Shards in the generation.
    pub of: u32,
    /// Segment key (hex).
    pub key: String,
}

impl Unit {
    /// `repo#index/of`, as reported for shards that did not answer.
    pub fn label(&self) -> String {
        format!("{}#{}/{}", self.repo, self.index, self.of)
    }
}

/// The shards of a generation (overlays are not federated: INC-044 reads default branches).
pub fn units(rec: &GenerationRecord) -> Vec<Unit> {
    let keys = rec.indexes.get("lexical").cloned().unwrap_or_default();
    let of = keys.len() as u32;
    keys.into_iter()
        .enumerate()
        .map(|(i, key)| Unit {
            repo: rec.repo.clone(),
            generation: rec.id.clone(),
            commit: rec.commit.clone(),
            index: i as u32,
            of,
            key,
        })
        .collect()
}

/// The default-branch (`HEAD`) generation of each repository, in order; repositories without one are
/// skipped.
pub fn heads(
    catalog: &dyn CatalogStore,
    repos: &[String],
) -> Result<Vec<GenerationRecord>, cerag_catalog::CatalogError> {
    let mut out = Vec::new();
    for r in repos {
        if let Some(s) = catalog.resolve(r, "HEAD")?
            && let Some(g) = catalog.generation(&s.generation)?
        {
            out.push(g);
        }
    }
    Ok(out)
}

/// Where units live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShardMap {
    nodes: Vec<String>,
    /// Owners per unit.
    pub replicas: usize,
    /// Repositories with more shards than this are placed shard by shard.
    pub split_above: u32,
}

impl ShardMap {
    /// A map over `nodes` with `replicas` owners per unit.
    pub fn new(nodes: Vec<String>, replicas: usize) -> Self {
        let mut nodes = nodes;
        nodes.sort();
        nodes.dedup();
        Self {
            replicas: replicas.max(1),
            split_above: 1,
            nodes,
        }
    }

    /// The nodes.
    pub fn nodes(&self) -> &[String] {
        &self.nodes
    }

    /// The key a unit is placed by: its repository, or for a split repository the shard itself.
    pub fn placement_key(&self, u: &Unit) -> String {
        if u.of > self.split_above {
            format!("{}#{}", u.repo, u.index)
        } else {
            u.repo.clone()
        }
    }

    /// The nodes owning a placement key, primary first.
    pub fn owners_of(&self, key: &str) -> Vec<&str> {
        let mut scored: Vec<([u8; 32], &str)> = self
            .nodes
            .iter()
            .map(|n| {
                let mut h = blake3::Hasher::new_derive_key("cerag fleet placement v1");
                h.update(&(n.len() as u64).to_le_bytes());
                h.update(n.as_bytes());
                h.update(key.as_bytes());
                (*h.finalize().as_bytes(), n.as_str())
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.into_iter().take(self.replicas).map(|(_, n)| n).collect()
    }

    /// The nodes owning a unit, primary first.
    pub fn owners(&self, u: &Unit) -> Vec<&str> {
        self.owners_of(&self.placement_key(u))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(repo: &str, index: u32, of: u32) -> Unit {
        Unit {
            repo: repo.into(),
            generation: "g".into(),
            commit: "c".into(),
            index,
            of,
            key: format!("k{index}"),
        }
    }

    #[test]
    fn small_repositories_stay_whole_and_large_ones_spread() {
        let nodes: Vec<String> = (0..8).map(|i| format!("node-{i}")).collect();
        let m = ShardMap::new(nodes, 2);
        let a = m.owners(&unit("small", 0, 1));
        assert_eq!(a.len(), 2);
        assert_ne!(a[0], a[1]);
        // A monorepo's 64 shards land on every node.
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..64 {
            seen.insert(m.owners(&unit("mono", i, 64))[0].to_string());
        }
        assert_eq!(seen.len(), 8, "{seen:?}");
    }

    #[test]
    fn adding_a_node_moves_only_what_it_wins() {
        let nodes: Vec<String> = (0..10).map(|i| format!("node-{i}")).collect();
        let before = ShardMap::new(nodes.clone(), 1);
        let mut more = nodes;
        more.push("node-new".into());
        let after = ShardMap::new(more, 1);
        let (mut moved, mut to_new) = (0, 0);
        for r in 0..2_000 {
            let k = format!("repo-{r}");
            let (a, b) = (before.owners_of(&k)[0], after.owners_of(&k)[0]);
            if a != b {
                moved += 1;
                if b == "node-new" {
                    to_new += 1;
                }
            }
        }
        assert_eq!(moved, to_new, "keys only move to the new node");
        // About 1/11 of the keys move.
        assert!((100..300).contains(&moved), "{moved}");
    }
}
