//! Manifests, generations and refs (BP-06), backed by SQLite locally. Postgres for servers comes in BP-22.
//!
//! - [`manifest`]: a generation's file list as a Merkle tree stored in the segment store.
//! - [`generation`]: immutable generation records with content-derived IDs.
//! - [`catalog`]: generations, ref pointers with compare-and-swap moves, history and rollback.
//! - [`ingest`]: a commit to a published generation.
//! - [`gc`]: mark and sweep.
//! - [`Index`]: a segment store and a catalogue under one data directory.

pub mod catalog;
pub mod gc;
pub mod generation;
pub mod ingest;
pub mod manifest;

pub use catalog::{Catalog, CatalogError, RefMove, RefState};
pub use gc::{GcPolicy, GcReport, collect};
pub use generation::{GenerationKind, GenerationRecord, LayerState, NewGeneration, Stats};
pub use ingest::{IngestOptions, IngestReport, ingest};
pub use manifest::{Change, FileMode, FileRecord, ManifestError};

use cerag_cas::LocalStore;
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
