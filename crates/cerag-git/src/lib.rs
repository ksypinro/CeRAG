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

    /// Opens the bare repository at `path`, creating it if needed (the pipeline's mirrors, BP-23).
    pub fn open_or_init_bare(path: &Path) -> Result<Self> {
        if path.join("HEAD").is_file() {
            return Self::open(path);
        }
        std::fs::create_dir_all(path).map_err(|e| GitError {
            action: "init".into(),
            message: e.to_string(),
        })?;
        run(Some(path), "init", ["init", "--quiet", "--bare"])?;
        Self::open(path)
    }

    /// Fetches `refspecs` from `url` into this repository. A credential header (`Authorization: …`)
    /// reaches Git through `GIT_CONFIG_*` environment variables, so it never appears on a command line
    /// or in the repository's configuration.
    pub fn fetch_from(&self, url: &str, refspecs: &[&str], header: Option<&str>) -> Result<()> {
        check_url(url)?;
        if refspecs.iter().any(|r| r.starts_with('-')) {
            return Err(GitError {
                action: "fetch".into(),
                message: "invalid refspec".into(),
            });
        }
        let mut c = git_command(Some(&self.path));
        c.args([
            "fetch",
            "--quiet",
            "--prune",
            "--no-tags",
            "--end-of-options",
            url,
        ])
        .args(refspecs);
        if let Some(h) = header {
            c.env("GIT_CONFIG_COUNT", "1")
                .env("GIT_CONFIG_KEY_0", "http.extraHeader")
                .env("GIT_CONFIG_VALUE_0", h);
        }
        let out = c.output().map_err(|e| GitError {
            action: "fetch".into(),
            message: e.to_string(),
        })?;
        if !out.status.success() {
            return Err(GitError {
                action: "fetch".into(),
                message: String::from_utf8_lossy(&out.stderr).trim().into(),
            });
        }
        Ok(())
    }

    /// Whether the repository has `commit`.
    pub fn has_commit(&self, commit: &str) -> bool {
        !commit.starts_with('-')
            && run(
                Some(&self.path),
                "cat-file",
                ["cat-file", "-e", &format!("{commit}^{{commit}}")],
            )
            .is_ok()
    }

    /// The best common ancestor of two commits.
    pub fn merge_base(&self, a: &str, b: &str) -> Result<String> {
        if a.starts_with('-') || b.starts_with('-') {
            return Err(GitError {
                action: "merge-base".into(),
                message: "invalid revision".into(),
            });
        }
        let out = run(Some(&self.path), "merge-base", ["merge-base", a, b])?;
        Ok(String::from_utf8_lossy(&out).trim().to_string())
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
        self.refs_under(&["refs/heads", "refs/tags"])
    }

    /// Refs under the given prefixes (`refs/remotes/origin`, ...) with their commit IDs, tags peeled.
    pub fn refs_under(&self, prefixes: &[&str]) -> Result<Vec<(String, String)>> {
        let mut args = vec![
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(*objectname)",
        ];
        args.extend_from_slice(prefixes);
        let out = run(Some(&self.path), "for-each-ref", args)?;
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

    /// Commits reachable from `to` but not from `from`, newest first, with committer times (Unix
    /// seconds). At most `max`.
    pub fn commits_between(&self, from: &str, to: &str, max: usize) -> Result<Vec<(String, i64)>> {
        check_oid(from, "rev-list")?;
        check_oid(to, "rev-list")?;
        let out = run(
            Some(&self.path),
            "rev-list",
            [
                "log",
                "--format=%H %ct",
                &format!("--max-count={max}"),
                "--end-of-options",
                &format!("{from}..{to}"),
            ],
        )?;
        Ok(String::from_utf8_lossy(&out)
            .lines()
            .filter_map(|l| {
                let (h, t) = l.split_once(' ')?;
                Some((h.to_string(), t.trim().parse().ok()?))
            })
            .collect())
    }

    /// Commits from `commit` back that touched `path` (the whole repository when `None`), newest first
    /// (TOOL-020 `history`, mode `log`). A single file is followed across renames. `since` and `until`
    /// take anything `git log --since` accepts.
    pub fn log(&self, commit: &str, query: &LogQuery<'_>) -> Result<Vec<LogEntry>> {
        check_oid(commit, "log")?;
        let mut args: Vec<String> = vec![
            "log".into(),
            "-z".into(),
            "--no-color".into(),
            "--format=%x1e%H%x1f%an%x1f%at%x1f%s".into(),
            "--name-only".into(),
            format!("--max-count={}", query.max),
        ];
        if query.follow && query.path.is_some() {
            args.push("--follow".into());
        }
        for (flag, v) in [("--since", query.since), ("--until", query.until)] {
            if let Some(v) = v {
                if v.contains(['\n', '\0']) || v.starts_with('-') {
                    return Err(GitError {
                        action: "log".into(),
                        message: format!("invalid date `{v}`"),
                    });
                }
                args.push(format!("{flag}={v}"));
            }
        }
        args.push("--end-of-options".into());
        args.push(commit.into());
        args.push("--".into());
        if let Some(p) = query.path {
            args.push(p.into());
        }
        let out = run(Some(&self.path), "log", &args)?;
        let mut entries = Vec::new();
        for rec in out.split(|b| *b == 0x1e).filter(|r| !r.is_empty()) {
            let mut parts = rec.split(|b| *b == 0);
            let header = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
            let f: Vec<&str> = header.split('\x1f').collect();
            let [id, author, time, subject] = f.as_slice() else {
                continue;
            };
            let path = parts
                .map(|p| String::from_utf8_lossy(p).trim_start_matches('\n').to_string())
                .find(|p| !p.is_empty())
                .unwrap_or_default();
            entries.push(LogEntry {
                id: id.to_string(),
                author: author.to_string(),
                time: time.parse().unwrap_or(0),
                subject: subject.to_string(),
                path,
            });
        }
        Ok(entries)
    }

    /// The newest `max` commits reachable from `commit`, newest first, each with the files it changed and
    /// renames detected by similarity (`-M`, ING-008). With `path`, only commits touching it, followed
    /// across renames. Merge commits list no files.
    pub fn changes(&self, commit: &str, path: Option<&str>, max: usize) -> Result<Vec<CommitChanges>> {
        check_oid(commit, "log")?;
        let mut args: Vec<String> = vec![
            "log".into(),
            "-z".into(),
            "--raw".into(),
            "-M".into(),
            "--no-abbrev".into(),
            "--no-color".into(),
            "--format=%x1e%H%x1f%P%x1f%an%x1f%at%x1f%s".into(),
            format!("--max-count={max}"),
        ];
        if path.is_some() {
            args.push("--follow".into());
        }
        args.push("--end-of-options".into());
        args.push(commit.into());
        args.push("--".into());
        if let Some(p) = path {
            args.push(p.into());
        }
        let out = run(Some(&self.path), "log", &args)?;
        let mut commits = Vec::new();
        for rec in out.split(|b| *b == 0x1e).filter(|r| !r.is_empty()) {
            let mut tokens = rec
                .split(|b| *b == 0)
                .map(|t| String::from_utf8_lossy(t).trim_start_matches('\n').to_string());
            let header = tokens.next().unwrap_or_default();
            let f: Vec<&str> = header.split('\x1f').collect();
            let [id, parents, author, time, subject] = f.as_slice() else {
                continue;
            };
            let mut files = Vec::new();
            while let Some(meta) = tokens.next() {
                let Some(meta) = meta.strip_prefix(':') else {
                    continue;
                };
                let parts: Vec<&str> = meta.split(' ').collect();
                let [_, _, old_blob, new_blob, status] = parts.as_slice() else {
                    continue;
                };
                let kind = status.chars().next().unwrap_or('M');
                let similarity = status[1..].parse().ok();
                let first = tokens.next().unwrap_or_default();
                let (path, old_path) = if matches!(kind, 'R' | 'C') {
                    (tokens.next().unwrap_or_default(), Some(first))
                } else {
                    (first, None)
                };
                files.push(FileChange {
                    status: kind,
                    path,
                    old_path,
                    similarity,
                    old_blob: old_blob.to_string(),
                    new_blob: new_blob.to_string(),
                });
            }
            commits.push(CommitChanges {
                id: id.to_string(),
                parents: parents.split_whitespace().map(String::from).collect(),
                author: author.to_string(),
                time: time.parse().unwrap_or(0),
                subject: subject.to_string(),
                files,
            });
        }
        Ok(commits)
    }

    /// Who last changed each line of `path` at `commit`, lines `start..=end`, as runs of consecutive
    /// lines from one commit (TOOL-020 `history`, mode `blame`).
    pub fn blame(&self, commit: &str, path: &str, start: u32, end: u32) -> Result<Vec<BlameRange>> {
        check_oid(commit, "blame")?;
        let out = run(
            Some(&self.path),
            "blame",
            [
                "blame",
                "--porcelain",
                "-L",
                &format!("{start},{end}"),
                commit,
                "--",
                path,
            ],
        )?;
        struct Meta {
            author: String,
            time: i64,
            summary: String,
            filename: String,
        }
        let mut meta: std::collections::HashMap<String, Meta> = std::collections::HashMap::new();
        let mut lines: Vec<(u32, String)> = Vec::new();
        let mut current: Option<String> = None;
        for line in String::from_utf8_lossy(&out).lines() {
            if line.starts_with('\t') {
                continue; // the line's content: never read
            }
            let mut words = line.split(' ');
            let first = words.next().unwrap_or_default();
            if first.len() >= 40 && first.bytes().all(|b| b.is_ascii_hexdigit()) {
                let final_line: u32 = words.nth(1).and_then(|w| w.parse().ok()).unwrap_or(0);
                lines.push((final_line, first.to_string()));
                meta.entry(first.to_string()).or_insert(Meta {
                    author: String::new(),
                    time: 0,
                    summary: String::new(),
                    filename: String::new(),
                });
                current = Some(first.to_string());
                continue;
            }
            let Some(m) = current.as_ref().and_then(|c| meta.get_mut(c)) else {
                continue;
            };
            let value = line.split_once(' ').map(|(_, v)| v).unwrap_or_default();
            match first {
                "author" => m.author = value.to_string(),
                "author-time" => m.time = value.parse().unwrap_or(0),
                "summary" => m.summary = value.to_string(),
                "filename" => m.filename = value.to_string(),
                _ => {}
            }
        }
        lines.sort();
        let mut ranges: Vec<BlameRange> = Vec::new();
        for (n, c) in lines {
            if let Some(last) = ranges.last_mut()
                && last.commit == c
                && last.end_line + 1 == n
            {
                last.end_line = n;
                continue;
            }
            let m = &meta[&c];
            ranges.push(BlameRange {
                start_line: n,
                end_line: n,
                commit: c.clone(),
                author: m.author.clone(),
                time: m.time,
                summary: m.summary.clone(),
                path: m.filename.clone(),
            });
        }
        Ok(ranges)
    }
}

fn check_oid(oid: &str, action: &str) -> Result<()> {
    if oid.is_empty() || !oid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(GitError {
            action: action.into(),
            message: format!("expected a commit ID, got `{oid}`"),
        });
    }
    Ok(())
}

/// What [`Repo::log`] reads.
#[derive(Debug, Clone, Copy)]
pub struct LogQuery<'a> {
    /// Only commits touching this path.
    pub path: Option<&'a str>,
    /// Follow a single file across renames.
    pub follow: bool,
    /// At most this many commits.
    pub max: usize,
    /// Only commits after this date.
    pub since: Option<&'a str>,
    /// Only commits before this date.
    pub until: Option<&'a str>,
}

/// How a file changed in a commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    /// `A`, `M`, `D`, `R` (rename), `C` (copy) or `T` (type change).
    pub status: char,
    /// Path after the change (for a deletion, the deleted path).
    pub path: String,
    /// Path before a rename or copy.
    pub old_path: Option<String>,
    /// Rename or copy similarity, percent (ING-008).
    pub similarity: Option<u8>,
    /// Blob before (zeros for an addition).
    pub old_blob: String,
    /// Blob after (zeros for a deletion).
    pub new_blob: String,
}

/// One commit and the files it changed, from [`Repo::changes`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitChanges {
    /// Commit ID.
    pub id: String,
    /// Parent IDs.
    pub parents: Vec<String>,
    /// Author name.
    pub author: String,
    /// Author time, Unix seconds.
    pub time: i64,
    /// First line of the message.
    pub subject: String,
    /// Files changed against the first parent (none for merges).
    pub files: Vec<FileChange>,
}

/// The ID Git uses for "no blob".
pub const NULL_OID: &str = "0000000000000000000000000000000000000000";

/// One commit from [`Repo::log`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Commit ID.
    pub id: String,
    /// Author name.
    pub author: String,
    /// Author time, Unix seconds.
    pub time: i64,
    /// First line of the message.
    pub subject: String,
    /// The path's name in this commit (it changes across renames).
    pub path: String,
}

/// One run of lines from [`Repo::blame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlameRange {
    /// First line.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// Commit that last changed the lines.
    pub commit: String,
    /// Its author.
    pub author: String,
    /// Its author time, Unix seconds.
    pub time: i64,
    /// Its subject.
    pub summary: String,
    /// The file's name in that commit.
    pub path: String,
}

/// A Unix time as an ISO 8601 UTC timestamp, `2026-11-13T05:47:19Z`.
pub fn iso_utc(t: i64) -> String {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60
    )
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
