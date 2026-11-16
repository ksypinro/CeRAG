//! Bulk changes (BP-26, INC-084): mass renames, vendoring drops and repository merges.
//!
//! A new commit whose tree differs from the indexed one in many files is a bulk change. It is indexed
//! as a job with progress recorded in the catalogue (`bulk:<commit>`), lexical layer first: the
//! generation is published with its lexical layer ready and its graph pending, then the graph is
//! linked and the complete generation published. Searches see the new tree as soon as the first step
//! is done.

use cerag_git::TreeEntry;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// What makes a change bulk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BulkPolicy {
    /// At least this many files changed …
    pub min_files: usize,
    /// … or at least this share of the tree (with at least `min_files / 10` files).
    pub min_share: f64,
    /// Directories whose additions are vendoring.
    pub vendor_dirs: Vec<String>,
}

impl Default for BulkPolicy {
    fn default() -> Self {
        Self {
            min_files: 5_000,
            min_share: 0.3,
            vendor_dirs: [
                "vendor/",
                "third_party/",
                "third-party/",
                "node_modules/",
                "external/",
                "deps/",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect(),
        }
    }
}

/// The kind of bulk change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkKind {
    /// Mostly files moved with their content unchanged.
    MassRename,
    /// Mostly files added under vendoring directories.
    Vendoring,
    /// A merge commit bringing in another history.
    RepositoryMerge,
    /// Anything else large.
    MassEdit,
}

/// How two trees differ.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeDiff {
    /// Files only in the new tree.
    pub added: usize,
    /// Files only in the old tree.
    pub deleted: usize,
    /// Files in both with different content.
    pub modified: usize,
    /// Added files whose content was deleted elsewhere: moves.
    pub renamed: usize,
    /// Added files under vendoring directories.
    pub vendored: usize,
    /// Files in the new tree.
    pub files: usize,
}

impl TreeDiff {
    /// Files changed, counting a move once.
    pub fn changed(&self) -> usize {
        self.added + self.deleted + self.modified - self.renamed
    }
}

/// Compares two trees.
pub fn diff(old: &[TreeEntry], new: &[TreeEntry], policy: &BulkPolicy) -> TreeDiff {
    let before: HashMap<&str, &str> = old.iter().map(|e| (e.path.as_str(), e.oid.as_str())).collect();
    let after: HashMap<&str, &str> = new.iter().map(|e| (e.path.as_str(), e.oid.as_str())).collect();
    let mut d = TreeDiff {
        files: new.len(),
        ..Default::default()
    };
    let mut gone: HashMap<&str, usize> = HashMap::new();
    for (p, oid) in &before {
        if !after.contains_key(p) {
            d.deleted += 1;
            *gone.entry(oid).or_default() += 1;
        }
    }
    for (p, oid) in &after {
        match before.get(p) {
            Some(o) if o != oid => d.modified += 1,
            Some(_) => {}
            None => {
                d.added += 1;
                if let Some(n) = gone.get_mut(oid)
                    && *n > 0
                {
                    *n -= 1;
                    d.renamed += 1;
                } else if policy
                    .vendor_dirs
                    .iter()
                    .any(|v| p.starts_with(v.as_str()) || p.contains(&format!("/{v}")))
                {
                    d.vendored += 1;
                }
            }
        }
    }
    d
}

/// Whether a change is bulk, and of which kind. `parents` is the new commit's parent count.
pub fn classify(d: &TreeDiff, parents: usize, policy: &BulkPolicy) -> Option<BulkKind> {
    let changed = d.changed();
    let share = changed as f64 / d.files.max(1) as f64;
    let big = changed >= policy.min_files
        || (share >= policy.min_share && changed >= (policy.min_files / 10).max(1));
    if !big {
        return None;
    }
    Some(if d.renamed * 2 >= changed {
        BulkKind::MassRename
    } else if d.vendored * 2 >= changed {
        BulkKind::Vendoring
    } else if parents > 1 {
        BulkKind::RepositoryMerge
    } else {
        BulkKind::MassEdit
    })
}

/// Progress of a bulk job, stored as `bulk:<commit>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BulkJob {
    /// Commit.
    pub commit: String,
    /// Catalogue ref.
    pub ref_name: String,
    /// Kind.
    pub kind: BulkKind,
    /// The difference.
    pub diff: TreeDiff,
    /// `lexical`, `graph` or `done`.
    pub phase: String,
    /// When it started (Unix seconds).
    pub started: u64,
    /// Milliseconds to the lexical layer's publication.
    pub lexical_ms: Option<u64>,
    /// Milliseconds to the complete generation.
    pub done_ms: Option<u64>,
}

/// The settings key of a commit's bulk job.
pub fn key(commit: &str) -> String {
    format!("bulk:{commit}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_git::EntryKind;

    fn e(path: &str, oid: &str) -> TreeEntry {
        TreeEntry {
            path: path.into(),
            kind: EntryKind::File,
            oid: oid.into(),
            size: 10,
        }
    }

    fn policy() -> BulkPolicy {
        BulkPolicy {
            min_files: 100,
            ..Default::default()
        }
    }

    #[test]
    fn renames_vendoring_and_small_changes() {
        let old: Vec<TreeEntry> = (0..200)
            .map(|i| e(&format!("src/f{i}.rs"), &format!("o{i}")))
            .collect();
        // Everything moved to lib/.
        let moved: Vec<TreeEntry> = (0..200)
            .map(|i| e(&format!("lib/f{i}.rs"), &format!("o{i}")))
            .collect();
        let d = diff(&old, &moved, &policy());
        assert_eq!((d.added, d.deleted, d.renamed), (200, 200, 200));
        assert_eq!(d.changed(), 200);
        assert_eq!(classify(&d, 1, &policy()), Some(BulkKind::MassRename));
        // A vendoring drop.
        let mut vendored = old.clone();
        vendored.extend((0..150).map(|i| e(&format!("vendor/x/f{i}.go"), &format!("v{i}"))));
        let d = diff(&old, &vendored, &policy());
        assert_eq!(d.vendored, 150);
        assert_eq!(classify(&d, 1, &policy()), Some(BulkKind::Vendoring));
        // A merge of another history.
        let mut merged = old.clone();
        merged.extend((0..150).map(|i| e(&format!("other/f{i}.py"), &format!("m{i}"))));
        assert_eq!(
            classify(&diff(&old, &merged, &policy()), 2, &policy()),
            Some(BulkKind::RepositoryMerge)
        );
        // An ordinary commit.
        let mut small = old.clone();
        small[3] = e("src/f3.rs", "changed");
        assert_eq!(classify(&diff(&old, &small, &policy()), 1, &policy()), None);
    }
}
