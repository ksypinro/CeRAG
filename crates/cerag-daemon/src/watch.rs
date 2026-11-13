//! The file watcher (BP-10, ING-060).
//!
//! [`watch`] reports batches of working-tree changes. Events are debounced: a batch closes after a quiet
//! period (150 ms by default) or a maximum wait (1 s), so a checkout that touches 50,000 files becomes
//! one batch, not 50,000 updates. Each batch only says *that* something changed; the overlay update
//! compares the working tree with Git itself, so a lost or coalesced event cannot leave the overlay
//! wrong.
//!
//! Inside `.git`, only `HEAD`, `packed-refs` and `refs/` (except CERAG's own `refs/cerag/`) count: they
//! signal checkout, commit, pull and rebase (ING-063). Object writes and lock files are ignored.

use notify::{RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Watcher settings.
#[derive(Debug, Clone, Copy)]
pub struct WatchOptions {
    /// A batch closes after this long without events.
    pub quiet: Duration,
    /// A batch closes after this long regardless.
    pub max_wait: Duration,
}

impl Default for WatchOptions {
    fn default() -> Self {
        Self {
            quiet: Duration::from_millis(150),
            max_wait: Duration::from_secs(1),
        }
    }
}

/// A batch of changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    /// Distinct working-tree paths that changed (capped at 10,000; see `storm`).
    pub paths: Vec<PathBuf>,
    /// `HEAD` or a ref moved.
    pub head_moved: bool,
    /// More than 2,000 paths changed: an event storm such as a checkout.
    pub storm: bool,
}

/// What a path event means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relevance {
    /// A working-tree file.
    WorkTree,
    /// `HEAD` or a ref.
    Head,
    /// Nothing to act on.
    Ignore,
}

/// Whether an event can mean changed content. Reads are not changes: inotify reports opens and
/// access-time updates, and the overlay update itself reads the working tree, so counting them would make
/// every update trigger the next one (seen on Linux in BP-12; FSEvents never reports reads).
pub fn changes_content(kind: &notify::EventKind) -> bool {
    use notify::event::{EventKind, MetadataKind, ModifyKind};
    !matches!(
        kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Metadata(MetadataKind::AccessTime))
    )
}

/// Classifies an event path relative to the repository root.
pub fn relevance(root: &Path, path: &Path) -> Relevance {
    let Ok(rel) = path.strip_prefix(root) else {
        return Relevance::Ignore;
    };
    let mut parts = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    let Some(first) = parts.next() else {
        return Relevance::Ignore;
    };
    if first != ".git" {
        return Relevance::WorkTree;
    }
    let rest: Vec<String> = parts.collect();
    let last = rest.last().map(String::as_str).unwrap_or("");
    if last.ends_with(".lock") {
        return Relevance::Ignore;
    }
    match rest.first().map(String::as_str) {
        Some("HEAD") | Some("packed-refs") if rest.len() == 1 => Relevance::Head,
        Some("refs") if rest.get(1).map(String::as_str) != Some("cerag") => Relevance::Head,
        _ => Relevance::Ignore,
    }
}

/// Watches `root` and calls `on_batch` for each batch until it returns `false`.
/// `on_ready` runs once the watch is registered, so nothing saved after that point can be missed; do the
/// initial work there.
pub fn watch(
    root: &Path,
    opts: WatchOptions,
    on_ready: impl FnOnce(),
    mut on_batch: impl FnMut(Batch) -> bool,
) -> Result<(), String> {
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if let Ok(ev) = res
            && changes_content(&ev.kind)
        {
            let _ = tx.send(ev.paths);
        }
    })
    .map_err(|e| e.to_string())?;
    watcher
        .watch(&root, RecursiveMode::Recursive)
        .map_err(|e| e.to_string())?;
    on_ready();
    loop {
        // Wait for the first event of a batch.
        let Ok(first) = rx.recv() else { return Ok(()) };
        let mut batch = Batch::default();
        let mut seen = std::collections::HashSet::new();
        let mut add = |paths: Vec<PathBuf>, batch: &mut Batch| {
            for p in paths {
                let p = p.canonicalize().unwrap_or(p);
                match relevance(&root, &p) {
                    Relevance::Head => batch.head_moved = true,
                    Relevance::WorkTree => {
                        if seen.insert(p.clone()) {
                            if batch.paths.len() < 10_000 {
                                batch.paths.push(p);
                            }
                            if seen.len() > 2_000 {
                                batch.storm = true;
                            }
                        }
                    }
                    Relevance::Ignore => {}
                }
            }
        };
        add(first, &mut batch);
        let started = Instant::now();
        loop {
            let left = opts.max_wait.saturating_sub(started.elapsed());
            if left.is_zero() {
                break;
            }
            match rx.recv_timeout(opts.quiet.min(left)) {
                Ok(paths) => add(paths, &mut batch),
                Err(mpsc::RecvTimeoutError::Timeout) => break,
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
            }
        }
        if (batch.paths.is_empty() && !batch.head_moved) || on_batch(batch) {
            continue;
        }
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relevance_of_paths() {
        let r = Path::new("/repo");
        assert_eq!(relevance(r, Path::new("/repo/src/a.rs")), Relevance::WorkTree);
        assert_eq!(relevance(r, Path::new("/repo/.git/HEAD")), Relevance::Head);
        assert_eq!(
            relevance(r, Path::new("/repo/.git/refs/heads/main")),
            Relevance::Head
        );
        assert_eq!(
            relevance(r, Path::new("/repo/.git/refs/cerag/snapshots/default/00000001")),
            Relevance::Ignore
        );
        assert_eq!(
            relevance(r, Path::new("/repo/.git/objects/ab/cdef")),
            Relevance::Ignore
        );
        assert_eq!(relevance(r, Path::new("/repo/.git/HEAD.lock")), Relevance::Ignore);
        assert_eq!(relevance(r, Path::new("/elsewhere/x")), Relevance::Ignore);
    }

    #[test]
    fn reads_are_not_changes() {
        use notify::event::{AccessKind, AccessMode, EventKind, MetadataKind, ModifyKind};
        assert!(!changes_content(&EventKind::Access(AccessKind::Open(
            AccessMode::Read
        ))));
        assert!(!changes_content(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(!changes_content(&EventKind::Modify(ModifyKind::Metadata(
            MetadataKind::AccessTime
        ))));
        assert!(changes_content(&EventKind::Modify(ModifyKind::Any)));
        assert!(changes_content(&EventKind::Any));
    }

    #[test]
    fn reading_files_does_not_make_a_batch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "a").unwrap();
        let r2 = root.clone();
        let mut worker = None;
        let mut batches = Vec::new();
        watch(
            &root,
            WatchOptions {
                quiet: Duration::from_millis(200),
                max_wait: Duration::from_secs(5),
            },
            || {
                worker = Some(std::thread::spawn(move || {
                    // Reads, directory listings and opens: what an overlay update does.
                    for _ in 0..20 {
                        let _ = std::fs::read(r2.join("src/a.txt"));
                        let _ = std::fs::read_dir(r2.join("src")).map(|d| d.count());
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    std::fs::write(r2.join("src/marker.txt"), "m").unwrap();
                }))
            },
            |b| {
                batches.push(b);
                false
            },
        )
        .unwrap();
        worker.unwrap().join().unwrap();
        assert_eq!(batches.len(), 1);
        let names: Vec<String> = batches[0]
            .paths
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["marker.txt"], "only the write is a change");
    }

    #[test]
    fn a_storm_becomes_one_batch() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        let r2 = root.clone();
        let mut writer = None;
        let mut batches = Vec::new();
        let opts = WatchOptions {
            quiet: Duration::from_millis(400),
            max_wait: Duration::from_secs(10),
        };
        watch(
            &root,
            opts,
            // Write only once the watch is registered: earlier events are not reported.
            || {
                writer = Some(std::thread::spawn(move || {
                    for i in 0..3000 {
                        std::fs::write(r2.join(format!("src/f{i}.txt")), "x").unwrap();
                    }
                }))
            },
            |b| {
                batches.push(b);
                false
            },
        )
        .unwrap();
        writer.unwrap().join().unwrap();
        assert_eq!(batches.len(), 1);
        // FSEvents may coalesce events, so the path count varies; there is always at least one.
        assert!(!batches[0].paths.is_empty());
        println!("{} paths, storm {}", batches[0].paths.len(), batches[0].storm);
    }
}
