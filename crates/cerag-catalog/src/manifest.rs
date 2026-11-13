//! Manifests: the file list of a generation as a Merkle tree of directory nodes (ING-003).
//!
//! Each directory is a node listing its entries sorted by name; an entry is a child directory (by node
//! hash) or a file record. A node's hash is BLAKE3 of its canonical encoding, and nodes are stored in the
//! segment store under that hash. Two generations that differ in one file share every node except those
//! on that file's path, and a diff only walks subtrees whose hashes differ.

use cerag_cas::{SegmentKey, SegmentStore, payload};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Domain for manifest node keys.
pub const NODE_DOMAIN: &str = "cerag manifest node v1";

/// Class flag: the blob is a Git LFS pointer, not the real content (ING-007).
pub use cerag_classify::class::LFS_POINTER;

/// How a path is stored in Git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FileMode {
    /// Regular file.
    Regular,
    /// Executable file.
    Executable,
    /// Symbolic link; the blob holds the target.
    Symlink,
    /// Submodule; `blob_oid` is the pointed-to commit (ING-007).
    Submodule,
}

/// One file in a manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// Git object ID of the blob (or commit, for submodules).
    pub blob_oid: String,
    /// Blob size in bytes.
    pub size: u64,
    /// How the path is stored.
    pub mode: FileMode,
    /// Class bits from `cerag_classify::class` (ING-010).
    pub class_flags: u32,
    /// (class name, rule) for every set class bit, so a user can ask why (ING-012).
    pub reasons: Vec<(String, String)>,
    /// Detected language, filled in by BP-08.
    pub language: Option<String>,
    /// Segments derived from this file, by extractor ID, sorted.
    pub segments: Vec<(String, SegmentKey)>,
}

/// An entry in a directory node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Entry {
    /// A subdirectory, by node hash.
    Dir(SegmentKey),
    /// A file.
    File(FileRecord),
}

/// A directory node. Entries are sorted by name (bytewise).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirNode {
    /// Name and entry, sorted.
    pub entries: Vec<(String, Entry)>,
}

impl DirNode {
    fn key(&self) -> Result<(SegmentKey, Vec<u8>), cerag_cas::CasError> {
        let canonical = payload(self)?;
        Ok((SegmentKey::of_content(NODE_DOMAIN, &canonical), canonical))
    }
}

/// Errors building or reading manifests.
#[derive(Debug)]
pub enum ManifestError {
    /// The store failed.
    Store(cerag_cas::CasError),
    /// A node referenced by a manifest is missing.
    MissingNode(SegmentKey),
    /// Two entries had the same path, or a path was both a file and a directory.
    Conflict(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManifestError::Store(e) => write!(f, "{e}"),
            ManifestError::MissingNode(k) => write!(f, "manifest node {k} is missing"),
            ManifestError::Conflict(p) => write!(f, "conflicting entries at `{p}`"),
        }
    }
}

impl std::error::Error for ManifestError {}

impl From<cerag_cas::CasError> for ManifestError {
    fn from(e: cerag_cas::CasError) -> Self {
        ManifestError::Store(e)
    }
}

#[derive(Default)]
struct Tree {
    dirs: BTreeMap<String, Tree>,
    files: BTreeMap<String, FileRecord>,
}

/// Builds a manifest from `(path, record)` pairs, stores every node, and returns the root hash. Equal
/// inputs give an equal root regardless of input order.
pub fn build<S: SegmentStore>(
    store: &S,
    files: impl IntoIterator<Item = (String, FileRecord)>,
) -> Result<SegmentKey, ManifestError> {
    let mut root = Tree::default();
    for (path, rec) in files {
        let mut parts: Vec<&str> = path.split('/').collect();
        let name = parts.pop().unwrap_or_default().to_string();
        let mut node = &mut root;
        for p in parts {
            if node.files.contains_key(p) {
                return Err(ManifestError::Conflict(path.clone()));
            }
            node = node.dirs.entry(p.to_string()).or_default();
        }
        if node.dirs.contains_key(&name) || node.files.insert(name, rec).is_some() {
            return Err(ManifestError::Conflict(path));
        }
    }
    store_tree(store, &root)
}

fn store_tree<S: SegmentStore>(store: &S, t: &Tree) -> Result<SegmentKey, ManifestError> {
    let mut entries: Vec<(String, Entry)> = Vec::with_capacity(t.dirs.len() + t.files.len());
    for (name, sub) in &t.dirs {
        entries.push((name.clone(), Entry::Dir(store_tree(store, sub)?)));
    }
    for (name, rec) in &t.files {
        entries.push((name.clone(), Entry::File(rec.clone())));
    }
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let node = DirNode { entries };
    let (key, _) = node.key()?;
    store.put(&key, &node)?;
    Ok(key)
}

fn load<S: SegmentStore>(store: &S, key: &SegmentKey) -> Result<DirNode, ManifestError> {
    store.get::<DirNode>(key)?.ok_or(ManifestError::MissingNode(*key))
}

/// Every file in a manifest, in path order.
pub fn files<S: SegmentStore>(
    store: &S,
    root: &SegmentKey,
) -> Result<Vec<(String, FileRecord)>, ManifestError> {
    let mut out = Vec::new();
    walk(store, root, "", &mut out)?;
    Ok(out)
}

fn walk<S: SegmentStore>(
    store: &S,
    key: &SegmentKey,
    prefix: &str,
    out: &mut Vec<(String, FileRecord)>,
) -> Result<(), ManifestError> {
    for (name, entry) in load(store, key)?.entries {
        let path = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        match entry {
            Entry::Dir(k) => walk(store, &k, &path, out)?,
            Entry::File(r) => out.push((path, r)),
        }
    }
    Ok(())
}

/// Applies changes to a manifest: `Some(record)` sets a file, `None` removes it. Only the nodes on
/// changed paths are rewritten; everything else is shared with the old manifest (BP-10 overlays).
/// Directories left empty disappear. Returns the new root (an empty directory when nothing is left).
pub fn apply<S: SegmentStore>(
    store: &S,
    root: &SegmentKey,
    changes: &BTreeMap<String, Option<FileRecord>>,
) -> Result<SegmentKey, ManifestError> {
    let node = load(store, root)?;
    let refs: Vec<(&str, &Option<FileRecord>)> = changes.iter().map(|(k, v)| (k.as_str(), v)).collect();
    match apply_node(store, Some(node), &refs)? {
        Some(k) => Ok(k),
        None => {
            let empty = DirNode::default();
            let (key, _) = empty.key()?;
            store.put(&key, &empty)?;
            Ok(key)
        }
    }
}

fn apply_node<S: SegmentStore>(
    store: &S,
    node: Option<DirNode>,
    changes: &[(&str, &Option<FileRecord>)],
) -> Result<Option<SegmentKey>, ManifestError> {
    let mut entries: BTreeMap<String, Entry> =
        node.map(|n| n.entries.into_iter().collect()).unwrap_or_default();
    // Group changes by their first path component.
    let mut groups: BTreeMap<&str, Vec<(&str, &Option<FileRecord>)>> = BTreeMap::new();
    for (path, rec) in changes {
        match path.split_once('/') {
            Some((head, rest)) => groups.entry(head).or_default().push((rest, rec)),
            None => groups.entry(path).or_default().push(("", rec)),
        }
    }
    for (name, group) in groups {
        let here: Vec<&Option<FileRecord>> = group
            .iter()
            .filter(|(r, _)| r.is_empty())
            .map(|(_, v)| *v)
            .collect();
        let below: Vec<(&str, &Option<FileRecord>)> =
            group.iter().filter(|(r, _)| !r.is_empty()).copied().collect();
        if let Some(rec) = here.last() {
            match rec {
                Some(r) => {
                    entries.insert(name.to_string(), Entry::File(r.clone()));
                }
                None => {
                    if matches!(entries.get(name), Some(Entry::File(_))) {
                        entries.remove(name);
                    }
                }
            }
        }
        if !below.is_empty() {
            let child = match entries.get(name) {
                Some(Entry::Dir(k)) => Some(load(store, k)?),
                _ => None, // a file is replaced by a directory, or a new directory
            };
            match apply_node(store, child, &below)? {
                Some(k) => {
                    entries.insert(name.to_string(), Entry::Dir(k));
                }
                None => {
                    if matches!(entries.get(name), Some(Entry::Dir(_))) {
                        entries.remove(name);
                    }
                }
            }
        }
    }
    if entries.is_empty() {
        return Ok(None);
    }
    let mut v: Vec<(String, Entry)> = entries.into_iter().collect();
    v.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let node = DirNode { entries: v };
    let (key, _) = node.key()?;
    if !store.contains(&key)? {
        store.put(&key, &node)?;
    }
    Ok(Some(key))
}

/// One file's record, by path, walking only the nodes on its path.
pub fn lookup<S: SegmentStore>(
    store: &S,
    root: &SegmentKey,
    path: &str,
) -> Result<Option<FileRecord>, ManifestError> {
    let mut node = load(store, root)?;
    let mut parts = path.split('/').peekable();
    while let Some(name) = parts.next() {
        let Some((_, entry)) = node.entries.into_iter().find(|(n, _)| n == name) else {
            return Ok(None);
        };
        match (entry, parts.peek().is_some()) {
            (Entry::Dir(k), true) => node = load(store, &k)?,
            (Entry::File(r), false) => return Ok(Some(r)),
            _ => return Ok(None),
        }
    }
    Ok(None)
}

/// Every node key reachable from a root, including the root (for garbage collection).
pub fn node_keys<S: SegmentStore>(
    store: &S,
    root: &SegmentKey,
    out: &mut Vec<SegmentKey>,
) -> Result<(), ManifestError> {
    out.push(*root);
    for (_, entry) in load(store, root)?.entries {
        if let Entry::Dir(k) = entry {
            node_keys(store, &k, out)?;
        }
    }
    Ok(())
}

/// One difference between two manifests.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Change {
    /// Present only in the new manifest.
    Added(String),
    /// Present only in the old manifest.
    Removed(String),
    /// Present in both with a different record.
    Modified(String),
}

/// Differences between two manifests, walking only subtrees whose hashes differ. Sorted by path.
pub fn diff<S: SegmentStore>(
    store: &S,
    old: &SegmentKey,
    new: &SegmentKey,
) -> Result<Vec<Change>, ManifestError> {
    let mut out = Vec::new();
    diff_nodes(store, Some(*old), Some(*new), "", &mut out)?;
    out.sort_by(|a, b| path_of(a).cmp(path_of(b)));
    Ok(out)
}

fn path_of(c: &Change) -> &str {
    match c {
        Change::Added(p) | Change::Removed(p) | Change::Modified(p) => p,
    }
}

fn diff_nodes<S: SegmentStore>(
    store: &S,
    old: Option<SegmentKey>,
    new: Option<SegmentKey>,
    prefix: &str,
    out: &mut Vec<Change>,
) -> Result<(), ManifestError> {
    if old == new {
        return Ok(());
    }
    let a: BTreeMap<String, Entry> = match old {
        Some(k) => load(store, &k)?.entries.into_iter().collect(),
        None => BTreeMap::new(),
    };
    let b: BTreeMap<String, Entry> = match new {
        Some(k) => load(store, &k)?.entries.into_iter().collect(),
        None => BTreeMap::new(),
    };
    let names: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
    for name in names {
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        match (a.get(name), b.get(name)) {
            (Some(Entry::Dir(x)), Some(Entry::Dir(y))) => diff_nodes(store, Some(*x), Some(*y), &path, out)?,
            (Some(Entry::File(x)), Some(Entry::File(y))) => {
                if x != y {
                    out.push(Change::Modified(path));
                }
            }
            (old_e, new_e) => {
                // Added, removed, or a file replaced by a directory (or the reverse).
                if let Some(e) = old_e {
                    removed(store, e, &path, out)?;
                }
                if let Some(e) = new_e {
                    added(store, e, &path, out)?;
                }
            }
        }
    }
    Ok(())
}

fn added<S: SegmentStore>(
    store: &S,
    e: &Entry,
    path: &str,
    out: &mut Vec<Change>,
) -> Result<(), ManifestError> {
    match e {
        Entry::File(_) => out.push(Change::Added(path.to_string())),
        Entry::Dir(k) => {
            let mut fs = Vec::new();
            walk(store, k, path, &mut fs)?;
            out.extend(fs.into_iter().map(|(p, _)| Change::Added(p)));
        }
    }
    Ok(())
}

fn removed<S: SegmentStore>(
    store: &S,
    e: &Entry,
    path: &str,
    out: &mut Vec<Change>,
) -> Result<(), ManifestError> {
    match e {
        Entry::File(_) => out.push(Change::Removed(path.to_string())),
        Entry::Dir(k) => {
            let mut fs = Vec::new();
            walk(store, k, path, &mut fs)?;
            out.extend(fs.into_iter().map(|(p, _)| Change::Removed(p)));
        }
    }
    Ok(())
}
