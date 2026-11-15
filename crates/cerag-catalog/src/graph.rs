//! The graph layer of a generation (BP-14): the link step over every file with facts.
//!
//! The table is stored as the generation's `graph` index (one segment). Linking is incremental through
//! the link step's own cache in the segment store, so a new commit or an overlay re-resolves only the
//! files whose facts or dependencies changed.

use crate::IndexError;
use crate::ingest::FACTS_SEGMENT;
use crate::manifest::{self, FileRecord};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_git::Repo;
use cerag_link::{FileInput, LinkStats, LinkTable, is_manifest};
use std::collections::BTreeMap;

/// The index name in a generation record.
pub const GRAPH_INDEX: &str = "graph";

/// The index naming a segment that lists the link step's cache segments, which garbage collection
/// keeps alive with the generation.
pub const GRAPH_CACHE_INDEX: &str = "graph-cache";

/// Manifest files larger than this are not read for module resolution.
const MANIFEST_CAP: u64 = 4 << 20;

/// What a graph build did.
#[derive(Debug, Clone, Copy)]
pub struct GraphReport {
    /// The stored table.
    pub key: SegmentKey,
    /// The stored list of cache segments.
    pub cache: SegmentKey,
    /// Counts.
    pub stats: LinkStats,
    /// Files re-resolved (the rest came from the cache).
    pub resolved_files: u32,
    /// Time taken.
    pub elapsed: std::time::Duration,
}

/// Links the files of a manifest and stores the table.
pub fn build<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    files: &[(String, FileRecord)],
) -> Result<GraphReport, IndexError> {
    let mut inputs = Vec::new();
    let mut manifests = BTreeMap::new();
    for (path, rec) in files {
        if is_manifest(path) && rec.size <= MANIFEST_CAP {
            match repo.read_blob(&rec.blob_oid, MANIFEST_CAP) {
                Ok(bytes) => {
                    manifests.insert(path.clone(), bytes);
                }
                Err(e) => tracing::debug!(error = %e, "manifest not readable for linking"),
            }
        }
        if let Some((_, key)) = rec.segments.iter().find(|(n, _)| n == FACTS_SEGMENT) {
            inputs.push(FileInput {
                path: path.clone(),
                facts: *key,
                test: rec.class_flags & cerag_classify::class::TEST != 0,
            });
        }
    }
    let report =
        cerag_link::link(store, &inputs, &manifests).map_err(|e| IndexError::Corrupt(e.to_string()))?;
    let key =
        cerag_link::store_table(store, &report.table).map_err(|e| IndexError::Corrupt(e.to_string()))?;
    let mut cache_keys = report.cache.clone();
    cache_keys.sort();
    let cache = SegmentKey::of_content("cerag-link cache list v1", &cerag_cas::payload(&cache_keys)?);
    store.put(&cache, &cache_keys)?;
    Ok(GraphReport {
        key,
        cache,
        stats: report.table.stats,
        resolved_files: report.resolved_files,
        elapsed: report.elapsed,
    })
}

/// Links the files of the manifest at `root`.
pub fn build_for_root<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    root: &SegmentKey,
) -> Result<GraphReport, IndexError> {
    let files = manifest::files(store, root)?;
    build(repo, store, &files)
}

/// The index entries of a graph build for a generation record.
pub fn indexes(g: &GraphReport) -> [(String, Vec<String>); 2] {
    [
        (GRAPH_INDEX.to_string(), vec![g.key.to_hex()]),
        (GRAPH_CACHE_INDEX.to_string(), vec![g.cache.to_hex()]),
    ]
}

/// Loads a generation's link table, if it has one.
pub fn load<S: SegmentStore>(
    store: &S,
    generation: &crate::GenerationRecord,
) -> Result<Option<LinkTable>, IndexError> {
    let Some(key) = generation
        .indexes
        .get(GRAPH_INDEX)
        .and_then(|v| v.first())
        .and_then(|h| SegmentKey::from_hex(h))
    else {
        return Ok(None);
    };
    cerag_link::load_table(store, &key).map_err(|e| IndexError::Corrupt(e.to_string()))
}
