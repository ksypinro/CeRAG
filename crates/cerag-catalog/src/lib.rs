//! Manifests, generations and refs (BP-06), backed by SQLite locally. Postgres for servers comes in BP-22.
//!
//! - [`manifest`]: a generation's file list as a Merkle tree stored in the segment store.
//! - [`generation`]: immutable generation records with content-derived IDs.
//! - [`catalog`]: generations, ref pointers with compare-and-swap moves, history and rollback.
//! - [`ingest`]: a commit to a published generation.
//! - [`gc`]: mark and sweep.
//! - [`Index`]: a segment store and a catalogue under one data directory.

pub mod artefact;
pub mod canary;
pub mod catalog;
pub mod ci;
pub mod embed;
pub mod freshness;
pub mod gc;
pub mod generation;
pub mod graph;
pub mod inference;
pub mod ingest;
pub mod manifest;
pub mod migrate;
pub mod overlay;
pub mod packages;
pub mod precise;
pub mod queue;
pub mod runtime;
pub mod sample;
pub mod services;
pub mod store;

pub use artefact::{Artefact, ArtefactKind, ArtefactQuery};
pub use catalog::{Catalog, CatalogError, RefMove, RefState};
pub use gc::{GcPolicy, GcReport, collect};
pub use generation::{GenerationKind, GenerationRecord, LayerState, NewGeneration, Stats};
pub use ingest::{
    BlobScan, IngestOptions, IngestReport, ingest, ingest_audience, ingest_into, ingest_lexical_first,
};
pub use manifest::{Change, FileMode, FileRecord, ManifestError};
pub use overlay::{
    CommitOverlayOptions, OverlayIndex, OverlayOptions, OverlayReport, commit_overlay, overlay_ref,
    pull_request_ref, update_overlay,
};
pub use store::{CatalogStore, Dump, rollback_extractor};

use cerag_cas::{LocalStore, SegmentStore};
use std::path::{Path, PathBuf};

/// Errors from indexing.
#[derive(Debug)]
pub enum IndexError {
    /// Git failed.
    Git(cerag_git::GitError),
    /// The segment store failed.
    Store(cerag_cas::CasError),
    /// A manifest could not be built or read.
    Manifest(ManifestError),
    /// The catalogue failed.
    Catalog(CatalogError),
    /// Stored state is inconsistent.
    Corrupt(String),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexError::Git(e) => write!(f, "{e}"),
            IndexError::Store(e) => write!(f, "{e}"),
            IndexError::Manifest(e) => write!(f, "{e}"),
            IndexError::Catalog(e) => write!(f, "{e}"),
            IndexError::Corrupt(e) => write!(f, "index corrupt: {e}"),
        }
    }
}

impl std::error::Error for IndexError {}

impl From<cerag_git::GitError> for IndexError {
    fn from(e: cerag_git::GitError) -> Self {
        IndexError::Git(e)
    }
}
impl From<cerag_cas::CasError> for IndexError {
    fn from(e: cerag_cas::CasError) -> Self {
        IndexError::Store(e)
    }
}
impl From<ManifestError> for IndexError {
    fn from(e: ManifestError) -> Self {
        IndexError::Manifest(e)
    }
}
impl From<CatalogError> for IndexError {
    fn from(e: CatalogError) -> Self {
        IndexError::Catalog(e)
    }
}

/// Result type for indexing.
pub type Result<T> = std::result::Result<T, IndexError>;

/// Reads search candidates from a repository: decoded text with secrets masked, so search can never
/// find or show a secret (C-05).
pub struct RepoText<'a, S: SegmentStore> {
    /// The repository.
    pub repo: &'a cerag_git::Repo,
    /// The store holding the scans.
    pub store: &'a S,
}

impl<S: SegmentStore> cerag_lexical::TextSource for RepoText<'_, S> {
    fn text(&self, doc: &cerag_lexical::DocMeta) -> Option<String> {
        ingest::masked_text(
            self.repo,
            self.store,
            &doc.blob,
            cerag_classify::Limits::default().hard_cap,
        )
        .ok()
        .flatten()
    }
}

/// The result of [`Index::render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rendered {
    /// Redacted, display-safe text.
    Text(String),
    /// Content is not returned, and why.
    Withheld(cerag_classify::Withheld),
    /// No such path in the generation.
    Missing,
}

fn withheld_without_scan(c: cerag_classify::ClassSet) -> cerag_classify::Withheld {
    use cerag_classify::{Withheld, class};
    if c.has(class::IGNORED) {
        Withheld::Ignored
    } else if c.has(class::SENSITIVE) {
        Withheld::Sensitive
    } else if c.any(class::BINARY | class::LFS_POINTER) {
        Withheld::Binary
    } else {
        Withheld::Unscanned
    }
}

/// A segment store and a catalogue under one data directory: `segments/` and `catalog.sqlite`.
#[derive(Debug)]
pub struct Index {
    root: PathBuf,
    /// Content-addressed objects.
    pub store: LocalStore,
    /// Generations and refs.
    pub catalog: Catalog,
}

impl Index {
    /// Opens or creates the index at `root`.
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        std::fs::create_dir_all(&root)
            .map_err(|e| IndexError::Store(cerag_cas::CasError::Io(e.to_string())))?;
        let store = LocalStore::open(root.join("segments"))?;
        let catalog = Catalog::open(&root.join("catalog.sqlite"))?;
        Ok(Self { root, store, catalog })
    }

    /// The data directory.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The files of a generation, in path order.
    pub fn files(&self, generation: &str) -> Result<Vec<(String, FileRecord)>> {
        let rec = self
            .catalog
            .generation(generation)?
            .ok_or_else(|| IndexError::Corrupt(format!("no generation {generation}")))?;
        let root = rec
            .root()
            .ok_or_else(|| IndexError::Corrupt(format!("generation {generation} has a malformed root")))?;
        Ok(manifest::files(&self.store, &root)?)
    }

    fn root_of(&self, generation: &str) -> Result<cerag_cas::SegmentKey> {
        self.catalog
            .generation(generation)?
            .and_then(|r| r.root())
            .ok_or_else(|| IndexError::Corrupt(format!("no generation {generation}")))
    }

    /// One file's record in a generation.
    pub fn file(&self, generation: &str, path: &str) -> Result<Option<FileRecord>> {
        Ok(manifest::lookup(&self.store, &self.root_of(generation)?, path)?)
    }

    /// A file's stored scan, if its content was read.
    pub fn scan(&self, rec: &FileRecord) -> Result<Option<ingest::BlobScan>> {
        match rec.segments.iter().find(|(name, _)| name == ingest::SCAN_SEGMENT) {
            Some((_, key)) => Ok(self.store.get(key)?),
            None => Ok(None),
        }
    }

    /// A file's facts, if it was parsed (BP-08).
    pub fn facts(&self, rec: &FileRecord) -> Result<Option<cerag_facts::FactSegment>> {
        match rec
            .segments
            .iter()
            .find(|(name, _)| name == ingest::FACTS_SEGMENT)
        {
            Some((_, key)) => Ok(self.store.get(key)?),
            None => Ok(None),
        }
    }

    /// What search reads for a generation: its shards and the base documents an overlay hides
    /// (BP-10). For a base generation the hidden set is empty.
    pub fn search_view(
        &self,
        generation: &str,
    ) -> Result<(Vec<cerag_lexical::Shard>, std::collections::HashSet<String>)> {
        let rec = self
            .catalog
            .generation(generation)?
            .ok_or_else(|| IndexError::Corrupt(format!("no generation {generation}")))?;
        let mut shards = self.shards(generation)?;
        let mut hidden = std::collections::HashSet::new();
        for k in rec.indexes.get("overlay").into_iter().flatten() {
            let key = cerag_cas::SegmentKey::from_hex(k)
                .ok_or_else(|| IndexError::Corrupt(format!("bad overlay key {k}")))?;
            let o: OverlayIndex = self
                .store
                .get(&key)?
                .ok_or_else(|| IndexError::Corrupt(format!("overlay {k} is missing")))?;
            if o.replaces_base {
                shards.clear();
                hidden.clear();
            } else {
                hidden.extend(o.hidden);
            }
            shards.push(o.shard);
        }
        Ok((shards, hidden))
    }

    /// The lexical shards of a generation (BP-09).
    pub fn shards(&self, generation: &str) -> Result<Vec<cerag_lexical::Shard>> {
        let rec = self
            .catalog
            .generation(generation)?
            .ok_or_else(|| IndexError::Corrupt(format!("no generation {generation}")))?;
        let mut out = Vec::new();
        for k in rec.indexes.get("lexical").into_iter().flatten() {
            let key = cerag_cas::SegmentKey::from_hex(k)
                .ok_or_else(|| IndexError::Corrupt(format!("bad shard key {k}")))?;
            out.push(
                self.store
                    .get(&key)?
                    .ok_or_else(|| IndexError::Corrupt(format!("shard {k} is missing")))?,
            );
        }
        Ok(out)
    }

    /// A file's content through [`cerag_classify::ContentView`]: secrets redacted, hazardous Unicode
    /// visible, long lines truncated. This is the only way content leaves the index (C-05, SEC-034).
    /// `lines` selects a 1-based inclusive range.
    pub fn render(
        &self,
        repo: &cerag_git::Repo,
        generation: &str,
        path: &str,
        lines: Option<(usize, usize)>,
        opts: &cerag_classify::RenderOptions,
    ) -> Result<Rendered> {
        let Some(rec) = self.file(generation, path)? else {
            return Ok(Rendered::Missing);
        };
        let classes = cerag_classify::ClassSet(rec.class_flags);
        let Some(blob) = self.scan(&rec)? else {
            return Ok(Rendered::Withheld(withheld_without_scan(classes)));
        };
        let bytes = repo.read_blob(&rec.blob_oid, cerag_classify::Limits::default().hard_cap)?;
        let (_, text) = cerag_classify::decode(&bytes);
        let Some(text) = text else {
            return Ok(Rendered::Withheld(cerag_classify::Withheld::Binary));
        };
        match cerag_classify::ContentView::new(&text, &blob.scan, classes) {
            Ok(view) => Ok(Rendered::Text(match lines {
                Some((a, b)) => view.render_lines(a, b, opts),
                None => view.render(opts),
            })),
            Err(w) => Ok(Rendered::Withheld(w)),
        }
    }

    /// Paths that differ between two generations.
    pub fn diff(&self, old: &str, new: &str) -> Result<Vec<Change>> {
        let root = |id: &str| -> Result<cerag_cas::SegmentKey> {
            self.catalog
                .generation(id)?
                .and_then(|r| r.root())
                .ok_or_else(|| IndexError::Corrupt(format!("no generation {id}")))
        };
        Ok(manifest::diff(&self.store, &root(old)?, &root(new)?)?)
    }
}
