//! Validations stored per repository and commit range (ING-071), and the build status tools
//! report (ING-073).
//!
//! A validation holds for every later commit with the same cache key (toolchain, lockfiles,
//! install command) and the same recipe: the commit range runs from the validated commit until one
//! of those changes. Records are appended to `$CERAG_HOME/buildenv/<repo>/validations.jsonl`.

use crate::validate::{Status, Validation};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The store.
#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
}

/// A repository's build status (ING-073).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum BuildStatus {
    /// No validation recorded.
    Unknown,
    /// A recipe validated at `commit` and still applies.
    Validated {
        /// The validated commit.
        commit: String,
        /// Its cache key.
        cache_key: String,
    },
    /// No recipe validates: precise indexing and test execution are off, and tools say so.
    Unavailable {
        /// Why.
        reason: String,
        /// The commit of the last attempt.
        commit: String,
    },
    /// A recipe validated, but the toolchain, lockfiles or recipe have changed since: revalidate.
    Stale {
        /// The validated commit.
        commit: String,
    },
}

impl BuildStatus {
    /// A line for tools to show.
    pub fn note(&self) -> String {
        match self {
            BuildStatus::Unknown => "build: not validated yet".into(),
            BuildStatus::Validated { commit, .. } => {
                format!("build: validated at {}", &commit[..commit.len().min(12)])
            }
            BuildStatus::Unavailable { reason, .. } => {
                format!("build unavailable ({reason}): precise indexing and test execution are off")
            }
            BuildStatus::Stale { commit } => format!(
                "build: validated at {}, but the toolchain, lockfiles or recipe changed since",
                &commit[..commit.len().min(12)]
            ),
        }
    }
}

/// A key for a repository: a hash of its canonical path.
pub fn repo_key(repo: &Path) -> String {
    let p = repo.canonicalize().unwrap_or_else(|_| repo.to_path_buf());
    blake3::hash(p.display().to_string().as_bytes()).to_hex()[..16].to_string()
}

impl Store {
    /// The store under a CERAG home, for a repository.
    pub fn new(cerag_home: &Path, repo: &Path) -> Store {
        Store {
            dir: cerag_home.join("buildenv").join(repo_key(repo)),
        }
    }

    /// A project validation store within a repository. The root keeps the original store.
    pub fn for_project(home: &Path, repo: &Path, project: &str) -> Store {
        let mut store = Self::new(home, repo);
        if !project.is_empty() {
            let hash = blake3::hash(project.as_bytes()).to_hex();
            store.dir = store.dir.join("projects").join(&hash[..20]);
        }
        store
    }

    /// The store's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Appends a validation.
    pub fn record(&self, v: &Validation) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("validations.jsonl"))?;
        let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
        line.push(b'\n');
        f.write_all(&line)
    }

    /// Every validation, oldest first.
    pub fn all(&self) -> Vec<Validation> {
        std::fs::read_to_string(self.dir.join("validations.jsonl"))
            .map(|t| t.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    /// The latest validation that applies to a commit with this cache key and recipe.
    pub fn applying(&self, cache_key: &str, recipe_hash: &str) -> Option<Validation> {
        self.all()
            .into_iter()
            .rev()
            .find(|v| v.cache_key == cache_key && v.recipe_hash == recipe_hash)
    }

    /// The build status for the current cache key and recipe hash (`None`: compare with the latest
    /// record only).
    pub fn status(&self, current: Option<(&str, &str)>) -> BuildStatus {
        let all = self.all();
        let Some(last) = all.last() else {
            return BuildStatus::Unknown;
        };
        let last_ok = all.iter().rev().find(|v| v.status == Status::Success);
        match (last.status, last_ok) {
            (Status::Success, _) | (_, Some(_)) => {
                let v = last_ok.unwrap_or(last);
                match current {
                    Some((k, h)) if v.cache_key != k || v.recipe_hash != h => BuildStatus::Stale {
                        commit: v.commit.clone(),
                    },
                    _ => BuildStatus::Validated {
                        commit: v.commit.clone(),
                        cache_key: v.cache_key.clone(),
                    },
                }
            }
            _ => BuildStatus::Unavailable {
                reason: last
                    .reason
                    .clone()
                    .unwrap_or_else(|| "no recipe validates".into()),
                commit: last.commit.clone(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Recipe;

    fn v(commit: &str, key: &str, status: Status) -> Validation {
        Validation {
            commit: commit.into(),
            cache_key: key.into(),
            recipe_hash: "r".into(),
            recipe: Recipe::default(),
            status,
            reason: (status != Status::Success).then(|| "install failed".into()),
            steps: vec![],
            tests: None,
            duration_ms: 1,
            at: 0,
        }
    }

    #[test]
    fn validations_hold_for_a_commit_range_until_the_key_changes() {
        let home = tempfile::tempdir().unwrap();
        let s = Store::new(home.path(), Path::new("/repo/x"));
        assert_eq!(s.status(None), BuildStatus::Unknown);
        s.record(&v("aaa", "k1", Status::Failure)).unwrap();
        assert!(matches!(s.status(None), BuildStatus::Unavailable { .. }));
        assert!(
            s.status(None)
                .note()
                .starts_with("build unavailable (install failed)")
        );
        s.record(&v("bbb", "k1", Status::Success)).unwrap();
        assert_eq!(
            s.status(Some(("k1", "r"))),
            BuildStatus::Validated {
                commit: "bbb".into(),
                cache_key: "k1".into()
            }
        );
        assert_eq!(
            s.status(Some(("k2", "r"))),
            BuildStatus::Stale { commit: "bbb".into() }
        );
        assert_eq!(s.applying("k1", "r").unwrap().commit, "bbb");
        assert!(s.applying("k2", "r").is_none());
    }
}
