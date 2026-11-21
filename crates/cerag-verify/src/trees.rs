//! Fresh checkouts (VER-001): each test run gets its own clone of the base commit, made for this
//! verification, so nothing from the author's workspace or from another run is reused.
//!
//! - **base:** the base commit.
//! - **patched:** the base with the patch applied.
//! - **replay:** the patched tree with the base commit's versions of every test file (VER-033).
//! - **new tests on base:** the base with only the patch's test files applied.

use crate::patch::{Patch, is_test_path};
use std::path::{Path, PathBuf};

/// A run's tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    /// The base commit.
    Base,
    /// Base plus the patch.
    Patched,
    /// Patched implementation, base tests.
    Replay,
    /// Base implementation, the patch's tests.
    NewTestsOnBase,
}

impl Variant {
    /// A name for logs and reports.
    pub fn name(self) -> &'static str {
        match self {
            Variant::Base => "base",
            Variant::Patched => "patched",
            Variant::Replay => "replay",
            Variant::NewTestsOnBase => "new-tests-on-base",
        }
    }
}

fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let o = cerag_git::git_command(dir)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).to_string())
}

/// Makes trees for one verification.
#[derive(Debug)]
pub struct Trees {
    repo: PathBuf,
    commit: String,
    root: PathBuf,
    patch_file: PathBuf,
    patch: Patch,
    made: usize,
}

impl Trees {
    /// Trees of `repo` at `commit` (resolved), under `root`, for a patch.
    pub fn new(repo: &Path, rev: &str, root: &Path, patch_text: &str, patch: Patch) -> Result<Trees, String> {
        let repo = repo
            .canonicalize()
            .map_err(|e| format!("{}: {e}", repo.display()))?;
        let commit = git(
            Some(&repo),
            &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
        )?
        .trim()
        .to_string();
        std::fs::create_dir_all(root).map_err(|e| e.to_string())?;
        let patch_file = root.join("change.patch");
        std::fs::write(&patch_file, patch_text).map_err(|e| e.to_string())?;
        Ok(Trees {
            repo,
            commit,
            root: root.to_path_buf(),
            patch_file,
            patch,
            made: 0,
        })
    }

    /// The base commit.
    pub fn commit(&self) -> &str {
        &self.commit
    }

    /// A fresh clone at the base commit.
    pub fn fresh(&mut self, label: &str) -> Result<PathBuf, String> {
        self.made += 1;
        let dir = self.root.join(format!("{:02}-{label}", self.made));
        git(
            None,
            &[
                "clone",
                "--quiet",
                "--local",
                "--no-checkout",
                &self.repo.display().to_string(),
                &dir.display().to_string(),
            ],
        )?;
        git(Some(&dir), &["checkout", "--quiet", "--detach", &self.commit])?;
        Ok(dir)
    }

    /// Does the patch apply cleanly to the base?
    pub fn check(&mut self) -> Result<(), String> {
        let d = self.fresh("check")?;
        let r = git(
            Some(&d),
            &[
                "apply",
                "--check",
                "--whitespace=nowarn",
                &self.patch_file.display().to_string(),
            ],
        )
        .map(|_| ());
        let _ = std::fs::remove_dir_all(&d);
        r
    }

    fn apply(&self, dir: &Path, include: Option<&[String]>) -> Result<(), String> {
        let pf = self.patch_file.display().to_string();
        let mut args = vec!["apply".to_string(), "--whitespace=nowarn".to_string()];
        if let Some(inc) = include {
            if inc.is_empty() {
                return Ok(());
            }
            args.extend(inc.iter().map(|p| format!("--include={p}")));
        }
        args.push(pf);
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        git(Some(dir), &refs).map(|_| ())
    }

    /// The patch's test files (both sides of a rename).
    pub fn test_paths(&self) -> Vec<String> {
        let mut v = Vec::new();
        for f in &self.patch.files {
            for p in [&f.old_path, &f.new_path].into_iter().flatten() {
                if is_test_path(p) && !v.contains(p) {
                    v.push(p.clone());
                }
            }
        }
        v
    }

    /// A tree for a run.
    pub fn make(&mut self, v: Variant) -> Result<PathBuf, String> {
        let dir = self.fresh(v.name())?;
        match v {
            Variant::Base => {}
            Variant::Patched => self.apply(&dir, None)?,
            Variant::Replay => {
                self.apply(&dir, None)?;
                for f in &self.patch.files {
                    if let Some(o) = &f.old_path
                        && is_test_path(o)
                    {
                        git(Some(&dir), &["checkout", "--quiet", &self.commit, "--", o])?;
                    }
                    if let Some(n) = &f.new_path
                        && is_test_path(n)
                        && f.old_path.as_deref() != Some(n.as_str())
                    {
                        let _ = std::fs::remove_file(dir.join(n));
                    }
                }
            }
            Variant::NewTestsOnBase => self.apply(&dir, Some(&self.test_paths()))?,
        }
        Ok(dir)
    }

    /// A file's text at the base commit.
    pub fn base_text(&self, path: &str) -> Option<String> {
        git(Some(&self.repo), &["show", &format!("{}:{path}", self.commit)]).ok()
    }

    /// Removes every tree.
    pub fn cleanup(&self) {
        if let Ok(rd) = std::fs::read_dir(&self.root) {
            for e in rd.flatten() {
                if e.path().is_dir() {
                    let _ = std::process::Command::new("/bin/chmod")
                        .args(["-R", "u+w"])
                        .arg(e.path())
                        .status();
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
    }
}
