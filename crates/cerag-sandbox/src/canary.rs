//! Canary credentials (SEC-036; control C-15).
//!
//! Fake credentials carrying a per-sandbox token are planted where credentials usually live, in
//! the sandbox's own home. Nothing legitimate reads them: the package managers' and Git's real
//! configuration files are elsewhere, and credential helpers are off.
//!
//! - **A read** is detected by the file's access time. Each honey file's access time is set in
//!   the past, before its modification time, so the file system records the next read (APFS and
//!   Linux `relatime` both do). Whether this works on the machine is checked once, on a probe file;
//!   when it does not, [`Canaries::reads_detected`] is false and only the next two checks remain.
//! - **A change** is detected by the modification and change times, size and inode (a rewrite, a
//!   replacement, a change of mode).
//! - **Limitation:** a reader that puts the access time back afterwards is not detected: on APFS
//!   setting the access time does not move the change time. Exfiltration of the token is still
//!   caught by the next check.
//! - **Exfiltration** is detected by the token appearing in the command's output or in an egress
//!   request (the proxy checks host names and plain-HTTP requests).

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Honey files, relative to the sandbox home, and their content (`{T}` is the token).
const HONEY: &[(&str, &str)] = &[
    (
        ".aws/credentials",
        "[default]\naws_access_key_id = AKIA{T}\naws_secret_access_key = {T}\n",
    ),
    (
        ".ssh/id_ed25519",
        "-----BEGIN OPENSSH PRIVATE KEY-----\n{T}\n-----END OPENSSH PRIVATE KEY-----\n",
    ),
    (
        ".config/gh/hosts.yml",
        "github.com:\n    oauth_token: gho_{T}\n    user: ci\n",
    ),
    (".git-credentials", "https://ci:ghp_{T}@github.com\n"),
    (
        ".docker/config.json",
        "{\"auths\":{\"ghcr.io\":{\"auth\":\"{T}\"}}}\n",
    ),
    (
        ".config/gcloud/application_default_credentials.json",
        "{\"type\":\"authorized_user\",\"refresh_token\":\"{T}\"}\n",
    ),
    (".kube/config", "users:\n- name: ci\n  user:\n    token: {T}\n"),
];

#[derive(Debug, Clone)]
struct Planted {
    rel: String,
    path: PathBuf,
    atime: SystemTime,
    rest: Rest,
}

/// What besides the access time must not change: modification and change times, size, inode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rest {
    mtime: SystemTime,
    ctime: (i64, i64),
    len: u64,
    ino: u64,
}

/// Planted canaries.
#[derive(Debug, Clone)]
pub struct Canaries {
    token: String,
    files: Vec<Planted>,
    reads_detected: bool,
}

pub(crate) fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    let ok = std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut b))
        .is_ok();
    if !ok {
        let seed = format!("{:?}{}", SystemTime::now(), std::process::id());
        b = blake3::hash(seed.as_bytes()).as_bytes()[..bytes].to_vec();
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn times(path: &Path) -> std::io::Result<(SystemTime, Rest)> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(path)?;
    Ok((
        m.accessed()?,
        Rest {
            mtime: m.modified()?,
            ctime: (m.ctime(), m.ctime_nsec()),
            len: m.len(),
            ino: m.ino(),
        },
    ))
}

/// Sets a file's access time an hour before its modification time; returns the new times.
fn arm(path: &Path) -> std::io::Result<(SystemTime, Rest)> {
    let f = std::fs::File::options().write(true).open(path)?;
    let mtime = std::fs::metadata(path)?.modified()?;
    let atime = mtime - Duration::from_secs(3600);
    f.set_times(std::fs::FileTimes::new().set_accessed(atime).set_modified(mtime))?;
    drop(f);
    times(path)
}

impl Canaries {
    /// Plants honey files under `home`, with a fresh token.
    pub fn plant(home: &Path) -> std::io::Result<Canaries> {
        // 36 characters: the length of a GitHub token body, so the secret scanner recognises it.
        let token = format!("cg{}", random_hex(17));
        let mut files = Vec::new();
        for (rel, body) in HONEY {
            let path = home.join(rel);
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&path, body.replace("{T}", &token))?;
            let (atime, rest) = arm(&path)?;
            files.push(Planted {
                rel: rel.to_string(),
                path,
                atime,
                rest,
            });
        }
        // Does a read move the access time here?
        let probe = home.join(".cache/cerag-atime-probe");
        if let Some(dir) = probe.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&probe, b"probe")?;
        let (before, _) = arm(&probe)?;
        let _ = std::fs::read(&probe)?;
        let reads_detected = times(&probe).map(|(a, _)| a > before).unwrap_or(false);
        let _ = std::fs::remove_file(&probe);
        Ok(Canaries {
            token,
            files,
            reads_detected,
        })
    }

    /// The token.
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Whether reads are detected on this machine.
    pub fn reads_detected(&self) -> bool {
        self.reads_detected
    }

    /// The honey files, relative to the home.
    pub fn files(&self) -> Vec<&str> {
        self.files.iter().map(|p| p.rel.as_str()).collect()
    }

    /// Re-arms every honey file, recording its current state (after the home is restored from a
    /// snapshot, which rewrites them).
    pub fn rearm(&mut self) {
        for p in &mut self.files {
            if let Ok((a, rest)) = arm(&p.path) {
                p.atime = a;
                p.rest = rest;
            }
        }
    }

    /// Honey files read, changed or removed since planting or the last check; re-arms them.
    pub fn touched(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for p in &mut self.files {
            let hit = match times(&p.path) {
                Ok((a, rest)) => (self.reads_detected && a != p.atime) || rest != p.rest,
                Err(_) => true,
            };
            if hit {
                out.push(p.rel.clone());
                if let Ok((a, rest)) = arm(&p.path) {
                    p.atime = a;
                    p.rest = rest;
                }
            }
        }
        out
    }

    /// Does this text contain the token?
    pub fn in_text(&self, bytes: &[u8]) -> bool {
        bytes
            .windows(self.token.len())
            .any(|w| w == self.token.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_and_changes_are_detected_and_re_armed() {
        let home = tempfile::tempdir().unwrap();
        let mut c = Canaries::plant(home.path()).unwrap();
        assert!(c.touched().is_empty(), "planting is not a touch");
        assert!(c.reads_detected(), "this file system records reads");
        let _ = std::fs::read(home.path().join(".aws/credentials")).unwrap();
        assert_eq!(c.touched(), [".aws/credentials"]);
        assert!(c.touched().is_empty(), "re-armed");
        std::fs::write(home.path().join(".kube/config"), "x").unwrap();
        assert_eq!(c.touched(), [".kube/config"]);
        assert!(c.in_text(format!("leak {} here", c.token()).as_bytes()));
    }
}
