//! Workspaces (CHG-030, CHG-036, CHG-058's `workspace`).
//!
//! A workspace is a Git worktree of the repository, detached at the base commit, under
//! `$CERAG_HOME/workspaces/<id>`. Creation pins the base commit and returns the id. The diff is
//! everything that differs from the base, including new files, computed with a private index so
//! the repository's own index is never touched. Snapshots are diffs; restoring one resets the tree
//! to the base and applies it. Every Git command runs hardened ([`cerag_git::git_command`]): no
//! hooks, no filter or diff drivers, no system or global configuration.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// A workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Meta {
    /// Id (`ws-` and 12 hex digits).
    pub id: String,
    /// The repository it was made from.
    pub repo: PathBuf,
    /// The pinned base commit.
    pub base: String,
    /// Its directory.
    pub dir: PathBuf,
    /// Unix seconds.
    pub created: u64,
    /// Snapshot names, oldest first.
    pub snapshots: Vec<String>,
}

fn git(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Result<String, String> {
    let mut c = cerag_git::git_command(Some(dir));
    c.env("GIT_NO_LAZY_FETCH", "1");
    for (k, v) in env {
        c.env(k, v);
    }
    let o = c.args(args).output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// The workspaces under a root directory.
#[derive(Debug, Clone)]
pub struct Workspaces {
    /// `$CERAG_HOME/workspaces`.
    pub root: PathBuf,
}

impl Workspaces {
    /// Workspaces under `root`.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn meta_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }

    fn valid_id(id: &str) -> bool {
        id.len() == 15 && id.starts_with("ws-") && id[3..].bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// Creates a workspace of `repo` at `rev`.
    pub fn create(&self, repo: &Path, rev: &str) -> Result<Meta, String> {
        self.create_inner(repo, rev, None)
    }

    /// Creates or recovers the managed workspace with the controller's stable ID.
    pub fn create_named(&self, repo: &Path, rev: &str, id: &str) -> Result<Meta, String> {
        if !Self::valid_id(id) {
            return Err("invalid managed workspace id".into());
        }
        self.create_inner(repo, rev, Some(id))
    }

    fn create_inner(&self, repo: &Path, rev: &str, named: Option<&str>) -> Result<Meta, String> {
        let repo = repo
            .canonicalize()
            .map_err(|e| format!("{}: {e}", repo.display()))?;
        if rev.starts_with('-') {
            return Err(format!("`{rev}` is not a revision"));
        }
        let base = git(
            &repo,
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
            &[],
        )?
        .trim()
        .to_string();
        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let id = format!(
            "ws-{}",
            &blake3::hash(
                format!(
                    "{}|{base}|{:?}|{}",
                    repo.display(),
                    std::time::SystemTime::now(),
                    std::process::id()
                )
                .as_bytes()
            )
            .to_hex()[..12]
        );
        let id = named.unwrap_or(&id).to_owned();
        if named.is_some() && self.meta_path(&id).exists() {
            let meta = self.get(&id)?;
            if meta.base != base || meta.repo != repo {
                return Err("managed workspace identity changed".into());
            }
            return Ok(meta);
        }
        let dir = self.root.join(&id);
        if named.is_some() && dir.exists() {
            let head = git(&dir, &["rev-parse", "HEAD"], &[])?;
            if !dir.join(".git").is_file() || head.trim() != base {
                return Err("interrupted workspace does not match its pinned base".into());
            }
        } else {
            git(
                &repo,
                &[
                    "worktree",
                    "add",
                    "--detach",
                    "--quiet",
                    &dir.display().to_string(),
                    &base,
                ],
                &[],
            )?;
        }
        let m = Meta {
            id: id.clone(),
            repo,
            base,
            dir,
            created: now(),
            snapshots: Vec::new(),
        };
        if named.is_some() {
            let tmp = self.root.join(format!("{}.metadata.tmp", m.id));
            let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
            serde_json::to_writer(&file, &m).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())?;
            std::fs::rename(tmp, self.meta_path(&m.id)).map_err(|e| e.to_string())?;
            std::fs::File::open(&self.root)
                .and_then(|file| file.sync_all())
                .map_err(|e| e.to_string())?;
        } else {
            self.save(&m)?;
        }
        Ok(m)
    }

    fn save(&self, m: &Meta) -> Result<(), String> {
        std::fs::write(
            self.meta_path(&m.id),
            serde_json::to_string_pretty(m).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }

    /// A workspace by id.
    pub fn get(&self, id: &str) -> Result<Meta, String> {
        if !Self::valid_id(id) {
            return Err(format!("`{id}` is not a workspace id"));
        }
        let t = std::fs::read_to_string(self.meta_path(id)).map_err(|_| format!("no workspace {id}"))?;
        serde_json::from_str(&t).map_err(|e| e.to_string())
    }

    /// Every workspace.
    pub fn list(&self) -> Vec<Meta> {
        let mut out: Vec<Meta> = std::fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_str()
                    .and_then(|n| n.strip_suffix(".json"))
                    .map(String::from)
            })
            .filter_map(|id| self.get(&id).ok())
            .collect();
        out.sort_by_key(|m| m.created);
        out
    }

    /// Everything that differs from the base, as a binary-safe unified diff.
    pub fn diff(&self, m: &Meta) -> Result<String, String> {
        let tmp = self.root.join(format!("{}.index", m.id));
        let env = [("GIT_INDEX_FILE", tmp.as_path())];
        let r = (|| {
            git(&m.dir, &["read-tree", &m.base], &env)?;
            git(&m.dir, &["add", "-A", "."], &env)?;
            git(
                &m.dir,
                &[
                    "diff",
                    "--cached",
                    "--binary",
                    "--full-index",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-renames",
                    &m.base,
                ],
                &env,
            )
        })();
        let _ = std::fs::remove_file(&tmp);
        r
    }

    /// Changed paths with their status letter (`M`, `A`, `D`).
    pub fn status(&self, m: &Meta) -> Result<Vec<(String, String)>, String> {
        let p = cerag_verify::patch::parse(&self.diff(m)?);
        Ok(p.files
            .iter()
            .map(|c| {
                let s = match c.status {
                    cerag_verify::patch::Status::Added => "A",
                    cerag_verify::patch::Status::Deleted => "D",
                    _ => "M",
                };
                (s.to_string(), c.path().to_string())
            })
            .collect())
    }

    /// Saves the current diff as a named snapshot.
    pub fn snapshot(&self, m: &mut Meta) -> Result<String, String> {
        let name = format!("s{}", m.snapshots.len() + 1);
        let dir = self.root.join(format!("{}.snapshots", m.id));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        std::fs::write(dir.join(format!("{name}.patch")), self.diff(m)?).map_err(|e| e.to_string())?;
        m.snapshots.push(name.clone());
        self.save(m)?;
        Ok(name)
    }

    /// Resets the tree to the base, then applies a snapshot (none: back to the base).
    pub fn restore(&self, m: &Meta, snapshot: Option<&str>) -> Result<(), String> {
        let patch = match snapshot {
            Some(s) => {
                if !m.snapshots.iter().any(|x| x == s) {
                    return Err(format!("no snapshot {s} in {}", m.id));
                }
                Some(
                    self.root
                        .join(format!("{}.snapshots", m.id))
                        .join(format!("{s}.patch")),
                )
            }
            None => None,
        };
        self.restore_inner(m, patch.as_deref(), false)
    }

    /// Resets a private managed workspace to its base and reapplies a checkpoint file.
    pub fn restore_checkpoint(&self, m: &Meta, patch: Option<&Path>) -> Result<(), String> {
        if let Some(patch) = patch {
            std::fs::metadata(patch).map_err(|e| e.to_string())?;
        }
        self.locked(&m.id, || self.restore_inner(m, patch, true))?
    }

    fn restore_inner(&self, m: &Meta, patch: Option<&Path>, managed: bool) -> Result<(), String> {
        git(&m.dir, &["reset", "--quiet", "--hard", &m.base], &[])?;
        git(&m.dir, &["clean", if managed { "-fdxq" } else { "-fdq" }], &[])?;
        if let Some(p) = patch
            && std::fs::metadata(p).is_ok_and(|x| x.len() > 0)
        {
            git(
                &m.dir,
                &[
                    "apply",
                    "--binary",
                    "--whitespace=nowarn",
                    &p.display().to_string(),
                ],
                &[],
            )?;
        }
        Ok(())
    }

    /// Removes the workspace, its worktree and snapshots.
    pub fn discard(&self, m: &Meta) -> Result<(), String> {
        let r = git(
            &m.repo,
            &["worktree", "remove", "--force", &m.dir.display().to_string()],
            &[],
        );
        if r.is_err() && m.dir.exists() {
            std::fs::remove_dir_all(&m.dir).map_err(|e| e.to_string())?;
        }
        let _ = git(&m.repo, &["worktree", "prune"], &[]);
        let _ = std::fs::remove_dir_all(self.root.join(format!("{}.snapshots", m.id)));
        let _ = std::fs::remove_file(self.root.join(format!("{}.lock", m.id)));
        std::fs::remove_file(self.meta_path(&m.id)).map_err(|e| e.to_string())
    }

    /// Holds the workspace's lock while `f` runs: edits to one workspace never interleave, so an
    /// anchor check and the write that follows it are atomic.
    pub fn locked<T>(&self, id: &str, f: impl FnOnce() -> T) -> Result<T, String> {
        let f_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.root.join(format!("{id}.lock")))
            .map_err(|e| e.to_string())?;
        rustix::fs::flock(&f_lock, rustix::fs::FlockOperation::LockExclusive).map_err(|e| e.to_string())?;
        let out = f();
        let _ = rustix::fs::flock(&f_lock, rustix::fs::FlockOperation::Unlock);
        Ok(out)
    }
}
