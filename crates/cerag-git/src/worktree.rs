//! Working-tree changes, snapshot commits and restore (BP-10: ING-060, ING-062, ING-091, INC-093).
//!
//! Everything here leaves the user's branches, index and staging area alone:
//!
//! - changes are read with `--no-optional-locks`, so `.git/index` is not rewritten;
//! - file content is hashed with `--no-filters`, so blob IDs are the raw bytes, no clean filter or
//!   attribute driver runs, and restore is byte-exact;
//! - snapshots are built in a temporary index and recorded under `refs/cerag/snapshots/<workspace>/`,
//!   a namespace no branch, tag or default push refspec reaches;
//! - restore writes the working tree from blobs and never touches the index or `HEAD`.

use crate::{EntryKind, GitError, Repo, git_command};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

type Result<T> = std::result::Result<T, GitError>;

/// Snapshot ref namespace.
pub const SNAPSHOT_NAMESPACE: &str = "refs/cerag/snapshots";

/// Snapshots kept per workspace (ING-091 retention).
pub const SNAPSHOT_RETENTION: usize = 100;

fn err(action: &str, message: impl Into<String>) -> GitError {
    GitError {
        action: action.into(),
        message: message.into(),
    }
}

/// Runs git with optional stdin and extra environment.
fn git(
    repo: &Path,
    action: &str,
    args: &[&str],
    stdin: Option<&[u8]>,
    env: &[(&str, &str)],
) -> Result<Vec<u8>> {
    let mut c = git_command(Some(repo));
    c.arg("--no-optional-locks")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    c.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = c.spawn().map_err(|e| err(action, e.to_string()))?;
    if let Some(input) = stdin {
        let mut s = child.stdin.take().ok_or_else(|| err(action, "no stdin"))?;
        let data = input.to_vec();
        // Write from a thread so a large input cannot deadlock against a full stdout pipe.
        let writer = std::thread::spawn(move || {
            let _ = s.write_all(&data);
        });
        let out = child.wait_with_output().map_err(|e| err(action, e.to_string()))?;
        let _ = writer.join();
        return check(action, out);
    }
    let out = child.wait_with_output().map_err(|e| err(action, e.to_string()))?;
    check(action, out)
}

fn check(action: &str, out: std::process::Output) -> Result<Vec<u8>> {
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(err(
            action,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

/// What happened to a path in the working tree relative to a commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangeKind {
    /// Present in both, content or mode differs.
    Modified,
    /// Tracked in the index or the commit, new relative to the commit.
    Added,
    /// Untracked and not ignored.
    Untracked,
    /// In the commit, gone from the working tree.
    Deleted,
}

/// A working-tree change with the blob it now has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkChange {
    /// Repository path with `/` separators.
    pub path: String,
    /// What happened.
    pub kind: ChangeKind,
    /// The new entry (`None` for deletions). Its blob is written to the object database.
    pub entry: Option<crate::TreeEntry>,
}

/// The commit `HEAD` points at, if any.
pub fn head(repo: &Repo) -> Option<String> {
    repo.resolve("HEAD").ok()
}

fn split_nul(b: &[u8]) -> Vec<String> {
    b.split(|x| *x == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Working-tree changes relative to `base` (a commit), including untracked files that are not ignored.
/// Every changed or new file is hashed into the object database without filters.
pub fn changes(repo: &Repo, base: &str) -> Result<Vec<WorkChange>> {
    let root = repo.path();
    let diff = git(
        root,
        "diff",
        &[
            "diff",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            base,
            "--",
        ],
        None,
        &[],
    )?;
    let parts = split_nul(&diff);
    let mut listed: Vec<(String, ChangeKind)> = Vec::new();
    let mut i = 0;
    while i + 1 < parts.len() {
        let kind = match parts[i].chars().next() {
            Some('D') => ChangeKind::Deleted,
            Some('A') => ChangeKind::Added,
            _ => ChangeKind::Modified, // M, T (type change), U (unmerged)
        };
        listed.push((parts[i + 1].clone(), kind));
        i += 2;
    }
    let untracked = git(
        root,
        "ls-files",
        &["ls-files", "--others", "--exclude-standard", "-z"],
        None,
        &[],
    )?;
    for p in split_nul(&untracked) {
        listed.push((p, ChangeKind::Untracked));
    }
    listed.sort();
    listed.dedup_by(|a, b| a.0 == b.0);

    // Hash regular files in one batch; symlinks by their target; skip directories (gitlinks).
    let mut out = Vec::with_capacity(listed.len());
    let mut batch: Vec<(usize, u64, EntryKind)> = Vec::new();
    for (path, kind) in listed {
        if kind == ChangeKind::Deleted {
            out.push(WorkChange {
                path,
                kind,
                entry: None,
            });
            continue;
        }
        let full = root.join(&path);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            out.push(WorkChange {
                path,
                kind: ChangeKind::Deleted,
                entry: None,
            });
            continue;
        };
        if meta.file_type().is_symlink() {
            let target = std::fs::read_link(&full).map_err(|e| err("readlink", e.to_string()))?;
            let bytes = target.to_string_lossy().into_owned().into_bytes();
            let oid = write_blob(repo, &bytes)?;
            out.push(WorkChange {
                entry: Some(crate::TreeEntry {
                    path: path.clone(),
                    kind: EntryKind::Symlink,
                    oid,
                    size: bytes.len() as u64,
                }),
                path,
                kind,
            });
        } else if meta.is_file() {
            if path.contains('\n') {
                continue; // `--stdin-paths` cannot carry it
            }
            let exec = is_executable(&meta);
            batch.push((
                out.len(),
                meta.len(),
                if exec {
                    EntryKind::Executable
                } else {
                    EntryKind::File
                },
            ));
            out.push(WorkChange {
                path,
                kind,
                entry: None,
            });
        }
    }
    if !batch.is_empty() {
        let input: String = batch
            .iter()
            .map(|(i, _, _)| format!("{}\n", out[*i].path))
            .collect();
        let oids = git(
            root,
            "hash-object",
            &["hash-object", "-w", "--no-filters", "--stdin-paths"],
            Some(input.as_bytes()),
            &[],
        )?;
        let oids: Vec<String> = String::from_utf8_lossy(&oids)
            .lines()
            .map(str::to_string)
            .collect();
        if oids.len() != batch.len() {
            return Err(err(
                "hash-object",
                format!("expected {} object IDs, got {}", batch.len(), oids.len()),
            ));
        }
        for ((i, size, kind), oid) in batch.into_iter().zip(oids) {
            let path = out[i].path.clone();
            out[i].entry = Some(crate::TreeEntry {
                path,
                kind,
                oid,
                size,
            });
        }
    }
    out.retain(|c| c.kind == ChangeKind::Deleted || c.entry.is_some());
    Ok(out)
}

#[cfg(unix)]
fn is_executable(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    meta.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Writes bytes as a blob and returns its ID.
pub fn write_blob(repo: &Repo, bytes: &[u8]) -> Result<String> {
    let out = git(
        repo.path(),
        "hash-object",
        &["hash-object", "-w", "--no-filters", "--stdin"],
        Some(bytes),
        &[],
    )?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// A snapshot commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The ref, for example `refs/cerag/snapshots/default/00000003`.
    pub reference: String,
    /// Sequence number within the workspace.
    pub seq: u64,
    /// The commit.
    pub commit: String,
    /// Paths that differ from `HEAD`.
    pub changed: usize,
}

fn check_workspace(ws: &str) -> Result<()> {
    if ws.is_empty()
        || ws.len() > 64
        || !ws
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(err("snapshot", format!("invalid workspace name `{ws}`")));
    }
    Ok(())
}

/// Snapshots of a workspace, oldest first.
pub fn snapshots(repo: &Repo, workspace: &str) -> Result<Vec<Snapshot>> {
    check_workspace(workspace)?;
    let prefix = format!("{SNAPSHOT_NAMESPACE}/{workspace}/");
    let out = git(
        repo.path(),
        "for-each-ref",
        &["for-each-ref", "--format=%(refname)%00%(objectname)", &prefix],
        None,
        &[],
    )?;
    let mut v: Vec<Snapshot> = String::from_utf8_lossy(&out)
        .lines()
        .filter_map(|l| {
            let (r, c) = l.split_once('\0')?;
            let seq = r.strip_prefix(&prefix)?.parse().ok()?;
            Some(Snapshot {
                reference: r.to_string(),
                seq,
                commit: c.to_string(),
                changed: 0,
            })
        })
        .collect();
    v.sort_by_key(|s| s.seq);
    Ok(v)
}

/// Records the working tree (tracked changes and untracked, non-ignored files) as a commit whose parent
/// is `HEAD`, under `refs/cerag/snapshots/<workspace>/<seq>`. Older snapshots beyond the retention are
/// removed.
pub fn snapshot(repo: &Repo, workspace: &str, message: &str) -> Result<Snapshot> {
    check_workspace(workspace)?;
    let root = repo.path();
    let head = head(repo);
    // The clock alone can repeat within a process (macOS reports microseconds), so a counter keeps
    // concurrent snapshots on separate index files.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = std::env::temp_dir().join(format!(
        "cerag-snapshot-{}-{}-{}.index",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let tmp_s = tmp.to_string_lossy().into_owned();
    let env = [("GIT_INDEX_FILE", tmp_s.as_str())];
    let result = (|| {
        match &head {
            Some(h) => git(root, "read-tree", &["read-tree", h], None, &env)?,
            None => git(root, "read-tree", &["read-tree", "--empty"], None, &env)?,
        };
        let empty_tree = git(
            root,
            "hash-object",
            &["hash-object", "-t", "tree", "--stdin"],
            Some(b""),
            &[],
        )?;
        let base = head
            .clone()
            .unwrap_or_else(|| String::from_utf8_lossy(&empty_tree).trim().to_string());
        let changes = changes(repo, &base)?;
        let mut removals = Vec::new();
        let mut info = Vec::new();
        for c in &changes {
            match &c.entry {
                None => {
                    removals.extend_from_slice(c.path.as_bytes());
                    removals.push(0);
                }
                Some(e) => {
                    let mode = match e.kind {
                        EntryKind::Executable => "100755",
                        EntryKind::Symlink => "120000",
                        _ => "100644",
                    };
                    info.extend_from_slice(format!("{mode} {}\t{}", e.oid, e.path).as_bytes());
                    info.push(0);
                }
            }
        }
        if !removals.is_empty() {
            git(
                root,
                "update-index",
                &["update-index", "-z", "--force-remove", "--stdin"],
                Some(&removals),
                &env,
            )?;
        }
        if !info.is_empty() {
            git(
                root,
                "update-index",
                &["update-index", "-z", "--index-info"],
                Some(&info),
                &env,
            )?;
        }
        let tree = String::from_utf8_lossy(&git(root, "write-tree", &["write-tree"], None, &env)?)
            .trim()
            .to_string();
        let ident = [
            ("GIT_AUTHOR_NAME", "CERAG snapshot"),
            ("GIT_AUTHOR_EMAIL", "snapshot@cerag.invalid"),
            ("GIT_COMMITTER_NAME", "CERAG snapshot"),
            ("GIT_COMMITTER_EMAIL", "snapshot@cerag.invalid"),
        ];
        let mut args = vec!["commit-tree", "--no-gpg-sign", tree.as_str(), "-m", message];
        if let Some(h) = &head {
            args.extend(["-p", h.as_str()]);
        }
        let commit = String::from_utf8_lossy(&git(root, "commit-tree", &args, None, &ident)?)
            .trim()
            .to_string();
        let seq = snapshots(repo, workspace)?.last().map(|s| s.seq + 1).unwrap_or(1);
        let reference = format!("{SNAPSHOT_NAMESPACE}/{workspace}/{seq:08}");
        // Create only: an empty old value fails if the ref already exists.
        git(
            root,
            "update-ref",
            &["update-ref", &reference, &commit, ""],
            None,
            &[],
        )?;
        Ok(Snapshot {
            reference,
            seq,
            commit,
            changed: changes.len(),
        })
    })();
    let _ = std::fs::remove_file(&tmp);
    let snap = result?;
    let all = snapshots(repo, workspace)?;
    if all.len() > SNAPSHOT_RETENTION {
        for s in &all[..all.len() - SNAPSHOT_RETENTION] {
            git(
                root,
                "update-ref",
                &["update-ref", "-d", &s.reference, &s.commit],
                None,
                &[],
            )?;
        }
    }
    Ok(snap)
}

/// What a restore did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// The snapshot of the state before the restore.
    pub safety: Snapshot,
    /// Files written.
    pub written: usize,
    /// Files removed.
    pub removed: usize,
}

/// Restores the working tree to a snapshot (or any commit): first snapshots the current state, then
/// writes and removes files so the working tree matches `target` byte for byte. The index, `HEAD` and
/// ignored files are left alone.
pub fn restore(repo: &Repo, workspace: &str, target: &str) -> Result<Restored> {
    let target = repo.resolve(target)?;
    let safety = snapshot(repo, workspace, &format!("before restoring {target}"))?;
    let root = repo.path();
    let raw = git(
        root,
        "diff-tree",
        &["diff-tree", "-r", "-z", "--no-renames", &safety.commit, &target],
        None,
        &[],
    )?;
    let mut fields = raw.split(|b| *b == 0).filter(|s| !s.is_empty());
    let (mut written, mut removed) = (0, 0);
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        // ":<old mode> <new mode> <old oid> <new oid> <status>"
        let meta = String::from_utf8_lossy(meta);
        let f: Vec<&str> = meta.trim_start_matches(':').split_whitespace().collect();
        let [_, new_mode, _, new_oid, status] = f.as_slice() else {
            continue;
        };
        let path = String::from_utf8_lossy(path).into_owned();
        crate::check_path(&path)
            .map_err(|e| err("restore", format!("refusing unsafe path {path:?}: {e:?}")))?;
        let full: PathBuf = root.join(&path);
        if status.starts_with('D') {
            if std::fs::symlink_metadata(&full).is_ok() {
                std::fs::remove_file(&full).map_err(|e| err("restore", format!("{path}: {e}")))?;
                removed += 1;
                prune_empty_dirs(root, full.parent());
            }
            continue;
        }
        if *new_mode == "160000" {
            continue; // submodule pointer: nothing to write
        }
        if let Some(dir) = full.parent() {
            std::fs::create_dir_all(dir).map_err(|e| err("restore", format!("{path}: {e}")))?;
        }
        let bytes = repo.read_blob(new_oid, u64::MAX)?;
        if std::fs::symlink_metadata(&full).is_ok() {
            std::fs::remove_file(&full).map_err(|e| err("restore", format!("{path}: {e}")))?;
        }
        if *new_mode == "120000" {
            #[cfg(unix)]
            std::os::unix::fs::symlink(String::from_utf8_lossy(&bytes).as_ref(), &full)
                .map_err(|e| err("restore", format!("{path}: {e}")))?;
        } else {
            std::fs::write(&full, &bytes).map_err(|e| err("restore", format!("{path}: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = if *new_mode == "100755" { 0o755 } else { 0o644 };
                std::fs::set_permissions(&full, std::fs::Permissions::from_mode(mode))
                    .map_err(|e| err("restore", e.to_string()))?;
            }
        }
        written += 1;
    }
    Ok(Restored {
        safety,
        written,
        removed,
    })
}

fn prune_empty_dirs(root: &Path, mut dir: Option<&Path>) {
    while let Some(d) = dir {
        if d == root || std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

/// Remotes whose configuration would push snapshot refs (`mirror = true`, or a push refspec covering
/// `refs/*` or `refs/cerag/*`).
pub fn push_risks(repo: &Repo) -> Result<Vec<String>> {
    let out = match git(
        repo.path(),
        "config",
        &["config", "--get-regexp", r"^remote\..*\.(mirror|push)$"],
        None,
        &[],
    ) {
        Ok(o) => o,
        Err(_) => return Ok(Vec::new()), // no such keys
    };
    let mut risks = Vec::new();
    for line in String::from_utf8_lossy(&out).lines() {
        let Some((key, value)) = line.split_once(' ') else {
            continue;
        };
        let v = value.trim().trim_start_matches('+');
        let risky = (key.ends_with(".mirror") && v == "true")
            || (key.ends_with(".push")
                && (v.starts_with("refs/*") || v.starts_with("refs/cerag") || v == "*"));
        if risky {
            risks.push(format!("{key} = {value}"));
        }
    }
    Ok(risks)
}
