//! Hardened Git access (BP-06, ING-001 to ING-007, ING-083).
//!
//! CERAG reads repositories it does not trust. Every Git call here:
//!
//! - ignores system and global configuration and runs with hooks disabled, fsmonitor off and no
//!   submodule recursion;
//! - allows only the `https`, `ssh` and `file` transports;
//! - never checks out a working tree, so no filter, smudge or diff driver configured by a repository can
//!   run.
//!
//! Reading is done with `git ls-tree` (recursive tree listing with modes and sizes) and a single
//! long-lived `git cat-file --batch` process per repository for blobs. See ADR 0011.

pub mod worktree;
use std::ffi::OsStr;
use std::fmt;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

/// A Git failure, with the command and Git's message.
#[derive(Debug)]
pub struct GitError {
    /// What was being done.
    pub action: String,
    /// Git's error output, or the I/O error.
    pub message: String,
}

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "git {}: {}", self.action, self.message)
    }
}

impl std::error::Error for GitError {}

type Result<T> = std::result::Result<T, GitError>;

/// Settings applied to every Git invocation.
const HARDENING: &[&str] = &[
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.sshCommand=ssh -o BatchMode=yes",
    "-c",
    "protocol.allow=never",
    "-c",
    "protocol.https.allow=always",
    "-c",
    "protocol.ssh.allow=always",
    "-c",
    "protocol.file.allow=always",
    "-c",
    "submodule.recurse=false",
    "-c",
    "fetch.recurseSubmodules=false",
    "-c",
    "core.askPass=",
    "-c",
    "credential.helper=",
    "-c",
    "uploadpack.allowFilter=true",
];

/// A Git command with the hardening applied and no inherited configuration.
pub fn git_command(dir: Option<&Path>) -> Command {
    let mut c = Command::new("git");
    c.args(HARDENING)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .stdin(Stdio::null());
    if let Some(d) = dir {
        c.current_dir(d);
    }
    c
}

fn run<I, S>(dir: Option<&Path>, action: &str, args: I) -> Result<Vec<u8>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let out = git_command(dir).args(args).output().map_err(|e| GitError {
        action: action.into(),
        message: e.to_string(),
    })?;
    if !out.status.success() {
        return Err(GitError {
            action: action.into(),
            message: String::from_utf8_lossy(&out.stderr).trim().into(),
        });
    }
    Ok(out.stdout)
}

/// Transports CERAG accepts for clone and fetch.
pub fn check_url(url: &str) -> Result<()> {
    let ok = url.starts_with("https://")
        || url.starts_with("ssh://")
        || url.starts_with("file://")
        || url.starts_with('/')
        || (url.contains('@') && url.contains(':') && !url.contains("://"));
    if ok && !url.starts_with('-') && !url.contains("::") {
        Ok(())
    } else {
        Err(GitError {
            action: "clone".into(),
            message: format!("refusing URL `{url}`: only https, ssh and file are allowed"),
        })
    }
}

/// Clone options.
#[derive(Debug, Clone, Copy, Default)]
pub struct CloneOptions {
    /// Partial clone: fetch blobs on demand (`--filter=blob:none`). For large repositories (ING-006).
    pub partial: bool,
    /// Shallow history depth, if any (ING-006).
    pub depth: Option<u32>,
}

/// The kind of a tree entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntryKind {
    /// A regular file (mode 100644).
    File,
    /// An executable file (mode 100755).
    Executable,
    /// A symbolic link (mode 120000). Its target is recorded, never followed.
    Symlink,
    /// A submodule pointer (mode 160000): the OID is a commit in another repository (ING-007).
    Submodule,
}

/// One entry of a recursive tree listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    /// Path relative to the repository root, with `/` separators.
    pub path: String,
    /// Entry kind.
    pub kind: EntryKind,
    /// Object ID: a blob, or a commit for submodules.
    pub oid: String,
    /// Blob size in bytes (zero for submodules).
    pub size: u64,
}

/// Why a path from a tree is unsafe to use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsafePath {
    /// Empty, `.` or `..` component, or a leading `/`.
    Traversal,
    /// A `.git` component (any case).
    GitDir,
    /// A control character, including NUL and newline.
    ControlCharacter,
}

/// Rejects paths that could escape a checkout or target Git's own directory if ever written to disk.
pub fn check_path(path: &str) -> std::result::Result<(), UnsafePath> {
    if path.chars().any(|c| c.is_control()) {
        return Err(UnsafePath::ControlCharacter);
    }
    if path.starts_with('/') || path.split('/').any(|c| c.is_empty() || c == "." || c == "..") {
        return Err(UnsafePath::Traversal);
    }
    if path.split('/').any(|c| c.eq_ignore_ascii_case(".git")) {
        return Err(UnsafePath::GitDir);
    }
    Ok(())
}

/// Detects a Git LFS pointer file (ING-007).
pub fn is_lfs_pointer(bytes: &[u8]) -> bool {
    bytes.len() < 1024 && bytes.starts_with(b"version https://git-lfs.github.com/spec/v1")
}

/// A local repository: a bare mirror owned by CERAG, or an existing clone.
pub struct Repo {
    path: PathBuf,
    reader: Mutex<Option<BlobReader>>,
}

impl fmt::Debug for Repo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Repo").field("path", &self.path).finish()
    }
}

impl Repo {
    /// Opens an existing repository (bare or not).
    pub fn open(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        run(Some(&path), "rev-parse", ["rev-parse", "--git-dir"])?;
        Ok(Self {
            path,
            reader: Mutex::new(None),
        })
    }

    /// Creates a bare mirror of `url` at `dest`. No working tree is ever checked out.
    pub fn clone_mirror(url: &str, dest: &Path, opts: CloneOptions) -> Result<Self> {
        check_url(url)?;
        let mut args: Vec<String> = vec![
            "clone".into(),
            "--quiet".into(),
            "--mirror".into(),
            "--no-local".into(),
        ];
        if opts.partial {
            args.push("--filter=blob:none".into());
        }
        if let Some(d) = opts.depth {
            args.push(format!("--depth={d}"));
        }
        args.push("--".into());
        args.push(url.into());
        args.push(dest.to_string_lossy().into_owned());
        run(None, "clone", &args)?;
        Self::open(dest)
    }

    /// The repository path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Fetches all branches and tags, pruning deleted ones.
    pub fn fetch(&self) -> Result<()> {
        run(
            Some(&self.path),
            "fetch",
            [
                "fetch",
                "--quiet",
                "--prune",
                "--tags",
                "origin",
                "+refs/heads/*:refs/heads/*",
            ],
        )
        .map(|_| ())
    }

    /// Resolves a revision to a full commit ID (ING-001).
    pub fn resolve(&self, rev: &str) -> Result<String> {
        if rev.starts_with('-') {
            return Err(GitError {
                action: "rev-parse".into(),
                message: format!("invalid revision `{rev}`"),
            });
        }
        let out = run(
            Some(&self.path),
            "rev-parse",
            [
                "rev-parse",
                "--verify",
                "--quiet",
                "--end-of-options",
                &format!("{rev}^{{commit}}"),
            ],
        )
        .map_err(|e| GitError {
            message: format!("cannot resolve `{rev}` to a commit {}", e.message),
            ..e
        })?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }

    /// Branches and tags with their commit IDs.
    pub fn refs(&self) -> Result<Vec<(String, String)>> {
        let out = run(
            Some(&self.path),
            "for-each-ref",
            [
                "for-each-ref",
                "--format=%(refname)%00%(objectname)%00%(*objectname)",
                "refs/heads",
                "refs/tags",
            ],
        )?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| {
                let mut p = l.split('\0');
                let (name, oid, peeled) = (p.next()?, p.next()?, p.next().unwrap_or(""));
                Some((
                    name.to_string(),
                    if peeled.is_empty() { oid } else { peeled }.to_string(),
                ))
            })
            .collect())
    }

    /// Every entry in the tree of `commit`, recursively, sorted by path (ING-003).
    pub fn ls_tree(&self, commit: &str) -> Result<Vec<TreeEntry>> {
        let out = run(
            Some(&self.path),
            "ls-tree",
            [
                "ls-tree",
                "-r",
                "-z",
                "-l",
                "--full-tree",
                "--end-of-options",
                commit,
            ],
        )?;
        let mut entries = Vec::new();
        for rec in out.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            // "<mode> SP <type> SP <oid> SP+ <size> TAB <path>"
            let tab = rec.iter().position(|b| *b == b'\t').ok_or_else(|| GitError {
                action: "ls-tree".into(),
                message: "unexpected output".into(),
            })?;
            let meta = String::from_utf8_lossy(&rec[..tab]);
            let path = String::from_utf8_lossy(&rec[tab + 1..]).into_owned();
            let f: Vec<&str> = meta.split_whitespace().collect();
            let [mode, _ty, oid, size] = f.as_slice() else {
                return Err(GitError {
                    action: "ls-tree".into(),
                    message: format!("unexpected entry `{meta}`"),
                });
            };
            let kind = match *mode {
                "100755" => EntryKind::Executable,
                "120000" => EntryKind::Symlink,
                "160000" => EntryKind::Submodule,
                _ => EntryKind::File,
            };
            entries.push(TreeEntry {
                path,
                kind,
                oid: oid.to_string(),
                size: size.parse().unwrap_or(0),
            });
        }
        entries.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        Ok(entries)
    }

    /// Reads a blob's raw bytes, refusing blobs larger than `max_bytes`. No filters are applied.
    pub fn read_blob(&self, oid: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let mut guard = self.reader.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(BlobReader::start(&self.path)?);
        }
        let reader = guard.as_mut().expect("started above");
        match reader.read(oid, max_bytes) {
            Ok(b) => Ok(b),
            Err(e) => {
                *guard = None; // restart the reader on the next call
                Err(e)
            }
        }
    }

    /// Up to `max` commits reachable from `rev`, newest first (including `rev` itself).
    pub fn ancestors(&self, rev: &str, max: usize) -> Result<Vec<String>> {
        let commit = self.resolve(rev)?;
        let out = run(
            Some(&self.path),
            "rev-list",
            [
                "rev-list",
                &format!("--max-count={max}"),
                "--end-of-options",
                &commit,
            ],
        )?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .map(str::to_string)
            .collect())
    }

    /// The object format: `sha1` or `sha256`.
    pub fn object_format(&self) -> Result<String> {
        let out = run(
            Some(&self.path),
            "rev-parse",
            ["rev-parse", "--show-object-format"],
        )?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
    }
}

/// A long-lived `git cat-file --batch` process.
struct BlobReader {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl BlobReader {
    fn start(repo: &Path) -> Result<Self> {
        let mut child = git_command(Some(repo))
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| GitError {
                action: "cat-file".into(),
                message: e.to_string(),
            })?;
        let stdin = child.stdin.take().expect("piped");
        let stdout = BufReader::new(child.stdout.take().expect("piped"));
        Ok(Self { child, stdin, stdout })
    }

    fn read(&mut self, oid: &str, max_bytes: u64) -> Result<Vec<u8>> {
        let err = |m: String| GitError {
            action: format!("cat-file {oid}"),
            message: m,
        };
        if !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(err("not an object ID".into()));
        }
        writeln!(self.stdin, "{oid}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| err(e.to_string()))?;
        let mut header = String::new();
        self.stdout
            .read_line(&mut header)
            .map_err(|e| err(e.to_string()))?;
        let parts: Vec<&str> = header.split_whitespace().collect();
        match parts.as_slice() {
            [_, "missing"] => Err(err("missing object".into())),
            [_, ty, size] => {
                let size: u64 = size.parse().map_err(|_| err(format!("bad header `{header}`")))?;
                let mut buf = vec![0u8; size as usize + 1]; // content plus trailing newline
                self.stdout.read_exact(&mut buf).map_err(|e| err(e.to_string()))?;
                buf.pop();
                if *ty != "blob" {
                    return Err(err(format!("object is a {ty}, not a blob")));
                }
                if size > max_bytes {
                    return Err(err(format!(
                        "blob is {size} bytes, over the {max_bytes}-byte limit"
                    )));
                }
                Ok(buf)
            }
            _ => Err(err(format!("bad header `{}`", header.trim()))),
        }
    }
}

impl Drop for BlobReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsafe_paths_are_rejected() {
        for ok in [
            "a",
            "src/main.rs",
            ".github/workflows/ci.yml",
            "a/.gitignore",
            "dir/.git-keep",
        ] {
            assert_eq!(check_path(ok), Ok(()), "{ok}");
        }
        assert_eq!(check_path("../etc/passwd"), Err(UnsafePath::Traversal));
        assert_eq!(check_path("a//b"), Err(UnsafePath::Traversal));
        assert_eq!(check_path("/abs"), Err(UnsafePath::Traversal));
        assert_eq!(check_path("x/.GIT/config"), Err(UnsafePath::GitDir));
        assert_eq!(check_path("a\nb"), Err(UnsafePath::ControlCharacter));
    }

    #[test]
    fn only_allowed_transports() {
        for ok in [
            "https://github.com/a/b.git",
            "ssh://git@host/a",
            "git@github.com:a/b.git",
            "/tmp/repo",
            "file:///tmp/r",
        ] {
            assert!(check_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "ext::sh -c touch% /tmp/pwned",
            "git://host/a",
            "http://host/a",
            "--upload-pack=evil",
            "fd::3",
        ] {
            assert!(check_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lfs_pointer_detection() {
        assert!(is_lfs_pointer(
            b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 12\n"
        ));
        assert!(!is_lfs_pointer(b"fn main() {}\n"));
    }
}
