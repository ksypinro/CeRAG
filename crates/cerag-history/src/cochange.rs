//! Co-change coupling over a window of commits (GRA-063), following renames (ING-008).

use cerag_git::CommitChanges;
use std::collections::{BTreeMap, HashMap};

/// Commits that change more files than this are left out of coupling (bulk edits, formatting, vendoring).
pub const DEFAULT_BULK: usize = 50;

/// A rename detected in a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rename {
    /// The commit.
    pub commit: String,
    /// The old path.
    pub from: String,
    /// The new path.
    pub to: String,
    /// Git's similarity, percent.
    pub similarity: u8,
}

/// How strongly another file changes with a given one.
#[derive(Debug, Clone, PartialEq)]
pub struct Coupling {
    /// The other file, by its current name.
    pub path: String,
    /// Commits that changed both.
    pub support: u32,
    /// support / commits that changed the given file.
    pub confidence: f64,
    /// The newest commit that changed both.
    pub last_commit: String,
}

/// Co-change counts over a window.
#[derive(Debug, Clone, Default)]
pub struct CoChange {
    /// Commits counted (bulk and merge commits excluded).
    pub commits: u32,
    /// Commits left out as bulk.
    pub bulk_skipped: u32,
    /// Renames seen, newest first.
    pub renames: Vec<Rename>,
    per_file: HashMap<String, u32>,
    pairs: HashMap<(String, String), (u32, String)>,
    alias: HashMap<String, String>,
}

impl CoChange {
    /// Mines `commits` (newest first, as `Repo::changes` returns them).
    pub fn mine(commits: &[CommitChanges], bulk: usize) -> Self {
        let mut c = CoChange::default();
        for commit in commits {
            // Renames first: in older commits, the old path means the file's current name.
            for f in &commit.files {
                if f.status == 'R'
                    && let Some(old) = &f.old_path
                {
                    let now = c.current(&f.path);
                    c.alias.insert(old.clone(), now);
                    c.renames.push(Rename {
                        commit: commit.id.clone(),
                        from: old.clone(),
                        to: f.path.clone(),
                        similarity: f.similarity.unwrap_or(0),
                    });
                }
            }
            if commit.files.is_empty() {
                continue;
            }
            if commit.files.len() > bulk {
                c.bulk_skipped += 1;
                continue;
            }
            c.commits += 1;
            let mut paths: Vec<String> = commit.files.iter().map(|f| c.current(&f.path)).collect();
            paths.sort();
            paths.dedup();
            for p in &paths {
                *c.per_file.entry(p.clone()).or_default() += 1;
            }
            for (i, a) in paths.iter().enumerate() {
                for b in &paths[i + 1..] {
                    let e = c
                        .pairs
                        .entry((a.clone(), b.clone()))
                        .or_insert_with(|| (0, commit.id.clone()));
                    e.0 += 1;
                }
            }
        }
        c
    }

    /// A path's name now, following renames seen so far (newest first).
    pub fn current(&self, path: &str) -> String {
        let mut p = path.to_string();
        let mut hops = 0;
        while let Some(next) = self.alias.get(&p) {
            if *next == p || hops > 64 {
                break;
            }
            p = next.clone();
            hops += 1;
        }
        p
    }

    /// Commits in the window that changed `path` (by its current name).
    pub fn changes_of(&self, path: &str) -> u32 {
        self.per_file.get(&self.current(path)).copied().unwrap_or(0)
    }

    /// Files that change with `path`, most often first.
    pub fn coupled(&self, path: &str, min_support: u32) -> Vec<Coupling> {
        let p = self.current(path);
        let n = self.changes_of(&p).max(1) as f64;
        let mut out: Vec<Coupling> = self
            .pairs
            .iter()
            .filter_map(|((a, b), (support, last))| {
                let other = if *a == p {
                    b
                } else if *b == p {
                    a
                } else {
                    return None;
                };
                (*support >= min_support).then(|| Coupling {
                    path: other.clone(),
                    support: *support,
                    confidence: *support as f64 / n,
                    last_commit: last.clone(),
                })
            })
            .collect();
        out.sort_by(|x, y| {
            y.support
                .cmp(&x.support)
                .then(y.confidence.total_cmp(&x.confidence))
                .then(x.path.cmp(&y.path))
        });
        out
    }

    /// Every file's change count, by current name.
    pub fn counts(&self) -> BTreeMap<&str, u32> {
        self.per_file.iter().map(|(k, v)| (k.as_str(), *v)).collect()
    }
}
