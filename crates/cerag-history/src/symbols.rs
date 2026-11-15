//! Symbol-level history (GRA-062): the commits whose syntax diff touched a symbol, newest first, tracked
//! across symbol renames, file renames and moves between files, ending at the commit that introduced it.

use crate::syntax::{Change, SymbolChange, diff};
use cerag_facts::FactSegment;
use cerag_git::{CommitChanges, NULL_OID, Repo};

/// Blobs larger than this are not parsed for history.
pub const BLOB_CAP: u64 = 2 << 20;

/// One commit in a symbol's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolEvent {
    /// Commit.
    pub commit: String,
    /// Author.
    pub author: String,
    /// Author time, Unix seconds.
    pub time: i64,
    /// Subject line.
    pub subject: String,
    /// The file at that commit.
    pub path: String,
    /// The symbol's qualified name at that commit.
    pub qualified: String,
    /// How the commit changed it.
    pub change: Change,
}

/// Parses a blob of a path; `None` when its language is not parsed.
pub type Parse<'a> = &'a dyn Fn(&str, &[u8]) -> Option<FactSegment>;

fn version(repo: &Repo, blob: &str, path: &str, parse: Parse<'_>) -> Option<(Vec<u8>, FactSegment)> {
    if blob == NULL_OID {
        return None;
    }
    let bytes = repo.read_blob(blob, BLOB_CAP).ok()?;
    let facts = parse(path, &bytes)?;
    Some((bytes, facts))
}

fn file_diff(
    repo: &Repo,
    commit: &CommitChanges,
    path: &str,
    parse: Parse<'_>,
) -> Option<(String, Vec<SymbolChange>)> {
    let f = commit.files.iter().find(|f| f.path == path)?;
    let old_path = f.old_path.clone().unwrap_or_else(|| f.path.clone());
    let old = version(repo, &f.old_blob, &old_path, parse);
    let new = version(repo, &f.new_blob, &f.path, parse);
    let changes = diff(
        old.as_ref().map(|(b, f)| (b.as_slice(), f)),
        new.as_ref().map(|(b, f)| (b.as_slice(), f)),
    );
    Some((old_path, changes))
}

/// The history of `qualified` in `path` as of `head`: at most `max` events, scanning at most
/// `max_commits` commits.
pub fn symbol_history(
    repo: &Repo,
    head: &str,
    path: &str,
    qualified: &str,
    max: usize,
    max_commits: usize,
    parse: Parse<'_>,
) -> Result<Vec<SymbolEvent>, String> {
    let mut events = Vec::new();
    let (mut cur_path, mut cur_q) = (path.to_string(), qualified.to_string());
    let mut from = head.to_string();
    let mut scanned = 0;
    'outer: while scanned < max_commits && events.len() < max {
        let commits = repo
            .changes(&from, Some(&cur_path), max_commits - scanned)
            .map_err(|e| e.to_string())?;
        if commits.is_empty() {
            break;
        }
        for c in &commits {
            scanned += 1;
            let Some((old_path, changes)) = file_diff(repo, c, &cur_path, parse) else {
                continue;
            };
            let Some(ch) = changes.iter().find(|x| x.qualified == cur_q) else {
                if old_path != cur_path {
                    // The file was renamed or moved (Git followed it) and the symbol came with it unchanged.
                    events.push(SymbolEvent {
                        commit: c.id.clone(),
                        author: c.author.clone(),
                        time: c.time,
                        subject: c.subject.clone(),
                        path: cur_path.clone(),
                        qualified: cur_q.clone(),
                        change: Change::Moved {
                            from: old_path.clone(),
                        },
                    });
                    if events.len() >= max {
                        break 'outer;
                    }
                    cur_path = old_path;
                }
                continue;
            };
            let mut change = ch.change.clone();
            let mut next: Option<(String, String)> = None;
            if change == Change::Added {
                // A move from another file in the same commit?
                for f in c.files.iter().filter(|f| f.path != cur_path).take(20) {
                    if let Some((op, other)) = file_diff(repo, c, &f.path, parse)
                        && let Some(r) = other
                            .iter()
                            .find(|o| o.change == Change::Removed && o.kind == ch.kind && o.shape == ch.shape)
                    {
                        change = Change::Moved { from: op.clone() };
                        next = Some((op, r.qualified.clone()));
                        break;
                    }
                }
            }
            events.push(SymbolEvent {
                commit: c.id.clone(),
                author: c.author.clone(),
                time: c.time,
                subject: c.subject.clone(),
                path: cur_path.clone(),
                qualified: cur_q.clone(),
                change: change.clone(),
            });
            if events.len() >= max {
                break 'outer;
            }
            match change {
                Change::Added => break 'outer,
                Change::Renamed { from: old } => cur_q = old,
                Change::Moved { .. } => {
                    let (p, q) = next.expect("a move names its source");
                    cur_path = p;
                    cur_q = q;
                    // Continue on the source file from this commit's parent.
                    match c.parents.first() {
                        Some(parent) => {
                            from = parent.clone();
                            continue 'outer;
                        }
                        None => break 'outer,
                    }
                }
                _ => {}
            }
            if old_path != cur_path {
                cur_path = old_path;
            }
        }
        break;
    }
    Ok(events)
}

/// One commit's syntax-level changes to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEvent {
    /// Commit ID.
    pub commit: String,
    /// Author name.
    pub author: String,
    /// Author time, Unix seconds.
    pub time: i64,
    /// Subject line.
    pub subject: String,
    /// The file's path in that commit.
    pub path: String,
    /// Its path before the commit (differs on a rename).
    pub old_path: String,
    /// Symbol changes; empty when the file's language is not parsed or only non-symbol lines changed.
    pub changes: Vec<SymbolChange>,
}

/// The syntax-level history of a file as of `head`, newest first, following renames: at most
/// `max_commits` commits.
pub fn file_history(
    repo: &Repo,
    head: &str,
    path: &str,
    max_commits: usize,
    parse: Parse<'_>,
) -> Result<Vec<FileEvent>, String> {
    let commits = repo
        .changes(head, Some(path), max_commits)
        .map_err(|e| e.to_string())?;
    let mut cur = path.to_string();
    let mut out = Vec::new();
    for c in &commits {
        let Some((old_path, changes)) = file_diff(repo, c, &cur, parse) else {
            continue;
        };
        out.push(FileEvent {
            commit: c.id.clone(),
            author: c.author.clone(),
            time: c.time,
            subject: c.subject.clone(),
            path: cur.clone(),
            old_path: old_path.clone(),
            changes,
        });
        cur = old_path;
    }
    Ok(out)
}
