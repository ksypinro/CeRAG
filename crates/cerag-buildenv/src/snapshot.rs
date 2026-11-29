//! Environment snapshots (ING-072): a validated environment's warm dependencies, keyed by a hash
//! of the toolchain, the lockfiles and the install command, reused by precise indexers, agent runs
//! and verification.
//!
//! Locally a snapshot is a directory under `$CERAG_HOME/buildenv/snapshots/<key>/`: the
//! workspace's dependency directories (`.venv`, `node_modules`, …), the sandbox home's package
//! caches, and a container definition ([`crate::container`]) that rebuilds the same environment
//! as an image on a server. Copies are clones on APFS, so they are cheap. Virtual environments
//! hold absolute paths, so the workspace's directories are restored only into the same workspace
//! path; the caches are restored anywhere.

use crate::Recipe;
use std::path::Path;

/// Lockfiles and manifests whose content keys a snapshot.
pub const LOCKFILES: &[&str] = &[
    "Cargo.lock",
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "uv.lock",
    "poetry.lock",
    "Pipfile.lock",
    "requirements.txt",
    "requirements-dev.txt",
    "requirements_test.txt",
    "requirements-test.txt",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "go.sum",
    "Gemfile.lock",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "rust-toolchain.toml",
    ".tool-versions",
];

/// Workspace directories kept.
pub const WORKSPACE_DIRS: &[&str] = &[".venv", "node_modules", ".cerag-wheels", ".cerag-site"];

/// Sandbox-home caches kept.
pub const HOME_DIRS: &[&str] = &[
    ".cache/pip",
    ".cache/uv",
    ".npm",
    ".cargo/registry",
    ".cargo/git",
    "go/pkg/mod",
    ".m2/repository",
    ".local/share/pnpm",
    ".bun/install/cache",
];

/// The cache key: toolchain versions, lockfile contents and the install command.
pub fn cache_key(ws: &Path, recipe: &Recipe, host: &crate::host::Host) -> String {
    let mut h = blake3::Hasher::new();
    for f in LOCKFILES {
        if let Ok(bytes) = std::fs::read(ws.join(f)) {
            h.update(f.as_bytes());
            h.update(b"\0");
            h.update(blake3::hash(&bytes).as_bytes());
        }
    }
    for tool in recipe.toolchain.keys() {
        h.update(tool.as_bytes());
        h.update(host.versions.get(tool).map(String::as_bytes).unwrap_or(b"?"));
    }
    if let Some(i) = recipe.get(crate::Field::Install) {
        h.update(i.as_bytes());
    }
    h.finalize().to_hex()[..20].to_string()
}

/// What a snapshot holds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Manifest {
    /// The cache key.
    pub key: String,
    /// The workspace path its directories came from.
    pub workspace: String,
    /// Workspace directories kept.
    pub workspace_dirs: Vec<String>,
    /// Home caches kept.
    pub home_dirs: Vec<String>,
    /// Bytes kept.
    pub bytes: u64,
    /// Seconds since the Unix epoch.
    pub created: u64,
    /// The container definition for the same environment.
    pub container: String,
}

/// The snapshot directory.
#[derive(Debug, Clone)]
pub struct Snapshots {
    dir: std::path::PathBuf,
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<u64> {
    let m = std::fs::symlink_metadata(from)?;
    if m.file_type().is_symlink() {
        std::os::unix::fs::symlink(std::fs::read_link(from)?, to)?;
        Ok(0)
    } else if m.is_dir() {
        std::fs::create_dir_all(to)?;
        let mut n = 0;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            n += copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(n)
    } else {
        std::fs::copy(from, to)
    }
}

fn replace(from: &Path, to: &Path) -> std::io::Result<u64> {
    if std::fs::symlink_metadata(to).is_ok() {
        if std::fs::symlink_metadata(to)?.is_dir() {
            std::fs::remove_dir_all(to)?;
        } else {
            std::fs::remove_file(to)?;
        }
    }
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p)?;
    }
    copy_tree(from, to)
}

impl Snapshots {
    /// Snapshots under a CERAG home.
    pub fn new(cerag_home: &Path) -> Snapshots {
        Snapshots {
            dir: cerag_home.join("buildenv").join("snapshots"),
        }
    }

    /// The manifest of a snapshot, when it exists.
    pub fn get(&self, key: &str) -> Option<Manifest> {
        serde_json::from_slice(&std::fs::read(self.dir.join(key).join("manifest.json")).ok()?).ok()
    }

    /// Saves the environment of a validated workspace and its sandbox home.
    pub fn save(&self, key: &str, ws: &Path, home: &Path, recipe: &Recipe) -> std::io::Result<Manifest> {
        let root = self.dir.join(key);
        let tmp = self.dir.join(format!(".{key}.partial"));
        if tmp.exists() {
            std::fs::remove_dir_all(&tmp)?;
        }
        let mut m = Manifest {
            key: key.into(),
            workspace: ws.display().to_string(),
            workspace_dirs: Vec::new(),
            home_dirs: Vec::new(),
            bytes: 0,
            created: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            container: crate::container::dockerfile(recipe),
        };
        for d in WORKSPACE_DIRS {
            if std::fs::symlink_metadata(ws.join(d)).is_ok_and(|x| x.is_dir()) {
                m.bytes += copy_tree(&ws.join(d), &tmp.join("ws").join(d))?;
                m.workspace_dirs.push(d.to_string());
            }
        }
        for d in HOME_DIRS {
            if std::fs::symlink_metadata(home.join(d)).is_ok_and(|x| x.is_dir()) {
                m.bytes += copy_tree(&home.join(d), &tmp.join("home").join(d))?;
                m.home_dirs.push(d.to_string());
            }
        }
        std::fs::create_dir_all(&tmp)?;
        std::fs::write(
            tmp.join("manifest.json"),
            serde_json::to_vec_pretty(&m).map_err(std::io::Error::other)?,
        )?;
        std::fs::write(tmp.join("Containerfile"), &m.container)?;
        if root.exists() {
            std::fs::remove_dir_all(&root)?;
        }
        std::fs::rename(&tmp, &root)?;
        Ok(m)
    }

    /// Restores a snapshot into a workspace and sandbox home. Returns the manifest and whether the
    /// workspace directories were restored (only into the same workspace path).
    pub fn restore(&self, key: &str, ws: &Path, home: &Path) -> std::io::Result<Option<(Manifest, bool)>> {
        let Some(m) = self.get(key) else { return Ok(None) };
        let root = self.dir.join(key);
        for d in &m.home_dirs {
            replace(&root.join("home").join(d), &home.join(d))?;
        }
        let same = Path::new(&m.workspace) == ws;
        if same {
            for d in &m.workspace_dirs {
                replace(&root.join("ws").join(d), &ws.join(d))?;
            }
        }
        Ok(Some((m, same)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_follow_lockfiles_and_snapshots_round_trip() {
        let home = tempfile::tempdir().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let sbhome = tempfile::tempdir().unwrap();
        let mut r = Recipe::default();
        r.set(
            crate::Field::Install,
            "pip install -r requirements.txt",
            crate::Source::Convention,
        );
        let host = crate::host::Host::default();
        std::fs::write(ws.path().join("requirements.txt"), "a==1\n").unwrap();
        let k1 = cache_key(ws.path(), &r, &host);
        std::fs::write(ws.path().join("requirements.txt"), "a==2\n").unwrap();
        let k2 = cache_key(ws.path(), &r, &host);
        assert_ne!(k1, k2);
        std::fs::write(ws.path().join("README"), "x").unwrap();
        assert_eq!(
            k2,
            cache_key(ws.path(), &r, &host),
            "other files do not change the key"
        );

        std::fs::create_dir_all(ws.path().join(".venv/bin")).unwrap();
        std::fs::write(ws.path().join(".venv/bin/python"), "py").unwrap();
        std::fs::create_dir_all(sbhome.path().join(".cache/pip/wheels")).unwrap();
        std::fs::write(sbhome.path().join(".cache/pip/wheels/a.whl"), "w").unwrap();
        let s = Snapshots::new(home.path());
        let m = s.save(&k2, ws.path(), sbhome.path(), &r).unwrap();
        assert_eq!(m.workspace_dirs, [".venv"]);
        assert_eq!(m.home_dirs, [".cache/pip"]);
        assert!(m.container.contains("pip install -r requirements.txt"));

        std::fs::remove_dir_all(ws.path().join(".venv")).unwrap();
        let fresh_home = tempfile::tempdir().unwrap();
        let with_slash = ws.path().join("");
        assert_ne!(with_slash.as_os_str(), ws.path().as_os_str());
        let (_, same) = s.restore(&k2, &with_slash, fresh_home.path()).unwrap().unwrap();
        assert!(same);
        assert!(ws.path().join(".venv/bin/python").exists());
        assert!(fresh_home.path().join(".cache/pip/wheels/a.whl").exists());
        let other = tempfile::tempdir().unwrap();
        let (_, same) = s.restore(&k2, other.path(), fresh_home.path()).unwrap().unwrap();
        assert!(
            !same && !other.path().join(".venv").exists(),
            "virtual environments are not moved"
        );
        assert!(s.restore("nope", ws.path(), fresh_home.path()).unwrap().is_none());
    }
}
