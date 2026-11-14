//! Where CERAG keeps its state: `$CERAG_HOME`, default `~/.cerag`.
//!
//! | Path | Contents |
//! |---|---|
//! | `index/` | Segment store and catalogue |
//! | `keys/cursor.key` | Cursor signing key (owner-only) |
//! | `run/` | Daemon socket and lock, mode 0700 |
//! | `logs/daemon.log` | Daemon and indexer log |
//!
//! The socket's directory is the access boundary: only its owner can reach the socket, as with an SSH
//! agent. When `run/daemon.sock` would exceed the platform's socket path limit, a private directory
//! under the system temporary directory is used instead, checked for ownership and mode.

use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// `$CERAG_HOME`, default `~/.cerag`.
pub fn home() -> PathBuf {
    std::env::var_os("CERAG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cerag")))
        .unwrap_or_else(|| PathBuf::from(".cerag"))
}

/// The index directory under [`home`].
pub fn index_dir() -> PathBuf {
    Layout::from_env().index_dir()
}

/// Socket paths longer than this do not fit `sockaddr_un` on every platform (macOS allows 104 bytes).
const MAX_SOCKET_PATH: usize = 100;

/// The files under one CERAG home.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// The home directory.
    pub home: PathBuf,
}

impl Layout {
    /// The layout under [`home`].
    pub fn from_env() -> Self {
        Self::new(home())
    }

    /// The layout under `home`.
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    /// The index directory.
    pub fn index_dir(&self) -> PathBuf {
        self.home.join("index")
    }

    /// The cursor signing key.
    pub fn cursor_key(&self) -> PathBuf {
        self.home.join("keys/cursor.key")
    }

    /// Where flight-recorder dumps go (BP-57): `cerag debug bundle`, and the ring after an internal
    /// error.
    pub fn debug_dir(&self) -> PathBuf {
        self.home.join("debug")
    }

    /// The daemon log.
    pub fn log_file(&self) -> PathBuf {
        self.home.join("logs/daemon.log")
    }

    /// The private run directory for the socket and lock.
    pub fn run_dir(&self) -> PathBuf {
        let preferred = self.home.join("run");
        if preferred.join("daemon.sock").as_os_str().len() <= MAX_SOCKET_PATH {
            return preferred;
        }
        let h = blake3::hash(self.home.as_os_str().as_encoded_bytes()).to_hex();
        std::env::temp_dir().join(format!(
            "cerag-{}-{}",
            rustix::process::getuid().as_raw(),
            &h[..12]
        ))
    }

    /// The daemon socket.
    pub fn socket(&self) -> PathBuf {
        self.run_dir().join("daemon.sock")
    }

    /// The single-instance lock.
    pub fn lock(&self) -> PathBuf {
        self.run_dir().join("daemon.lock")
    }
}

/// Creates the run directory with mode 0700, or checks an existing one: it must be a directory owned by
/// this user that no one else can read or write.
pub fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(dir) {
        Err(_) => {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|e| format!("{}: {e}", dir.display()))?;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("{}: {e}", dir.display()))
        }
        Ok(m) => {
            if !m.is_dir() {
                return Err(format!("{} is not a directory", dir.display()));
            }
            if m.uid() != rustix::process::getuid().as_raw() {
                return Err(format!("{} is owned by another user", dir.display()));
            }
            if m.mode() & 0o077 != 0 {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_homes_get_a_short_private_socket_path() {
        let short = Layout::new("/h");
        assert_eq!(short.socket(), PathBuf::from("/h/run/daemon.sock"));
        let long = Layout::new(format!("/{}", "x".repeat(120)));
        assert!(long.socket().as_os_str().len() <= MAX_SOCKET_PATH + 20);
        assert_ne!(
            long.run_dir(),
            Layout::new(format!("/{}", "y".repeat(120))).run_dir()
        );
    }

    #[test]
    fn private_dir_is_created_owner_only_and_tightened() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("run");
        ensure_private_dir(&d).unwrap();
        assert_eq!(std::fs::metadata(&d).unwrap().mode() & 0o777, 0o700);
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        ensure_private_dir(&d).unwrap();
        assert_eq!(std::fs::metadata(&d).unwrap().mode() & 0o777, 0o700);
        let f = t.path().join("file");
        std::fs::write(&f, "").unwrap();
        assert!(ensure_private_dir(&f).is_err());
    }
}
