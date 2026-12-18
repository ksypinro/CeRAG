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

/// The index naming the graph's statistics summary (GRA-083).
pub const GRAPH_STATS_INDEX: &str = "graph-stats";

/// Manifest files larger than this are not read for module resolution.
const MANIFEST_CAP: u64 = 4 << 20;

/// Project files (manifests, lockfiles, build, licence and configuration files) read per build, in
/// bytes; beyond it the rest are skipped.
const PROJECT_READ_CAP: u64 = 256 << 20;

/// What a graph build did.
#[derive(Debug, Clone)]
pub struct GraphReport {
    /// The stored table.
    pub key: SegmentKey,
    /// The stored list of cache segments.
    pub cache: SegmentKey,
    /// The stored statistics summary (GRA-083).
    pub summary_key: SegmentKey,
    /// The statistics summary.
    pub summary: cerag_link::stats::Summary,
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
    use cerag_classify::class;
    let mut inputs = Vec::new();
    let mut manifests = BTreeMap::new();
    let mut project_files = BTreeMap::new();
    let mut read_total: u64 = 0;
    let mut overrides = cerag_projects::Overrides::default();
    let mut flags = BTreeMap::new();
    for (path, rec) in files {
        if is_manifest(path) && rec.size <= MANIFEST_CAP {
            match repo.read_blob(&rec.blob_oid, MANIFEST_CAP) {
                Ok(bytes) => {
                    manifests.insert(path.clone(), bytes);
                }
                Err(e) => tracing::debug!(error = %e, "manifest not readable for linking"),
            }
        }
        // Project files (BP-17): never sensitive, secret-bearing, binary or ignored ones.
        let withheld = rec.class_flags
            & (class::SENSITIVE | class::HAS_SECRETS | class::BINARY | class::IGNORED | class::LFS_POINTER)
            != 0;
        if cerag_projects::is_project_file(path)
            && !withheld
            && rec.size <= cerag_projects::cap_for(path)
            && read_total + rec.size <= PROJECT_READ_CAP
        {
            match manifests.get(path) {
                Some(b) => {
                    project_files.insert(path.clone(), b.clone());
                }
                None => match repo.read_blob(&rec.blob_oid, cerag_projects::cap_for(path)) {
                    Ok(bytes) => {
                        read_total += bytes.len() as u64;
                        project_files.insert(path.clone(), bytes);
                    }
                    Err(e) => tracing::debug!(error = %e, "project file not readable"),
                },
            }
        }
        if path == cerag_core::config::FILE_NAME
            && let Ok(bytes) = repo.read_blob(&rec.blob_oid, MANIFEST_CAP)
            && let Ok(cfg) = cerag_core::config::parse_yaml(&String::from_utf8_lossy(&bytes))
        {
            flags = cfg.flags.clone();
            overrides = cerag_projects::Overrides {
                roots: cfg
                    .projects
                    .roots
                    .into_iter()
                    .map(|r| cerag_projects::RootOverride {
                        path: r.path,
                        name: r.name,
                    })
                    .collect(),
                exclude: cfg.projects.exclude,
            };
        }
        if let Some((_, key)) = rec.segments.iter().find(|(n, _)| n == FACTS_SEGMENT) {
            inputs.push(FileInput {
                path: path.clone(),
                facts: *key,
                test: rec.class_flags & class::TEST != 0,
            });
        }
    }
    let paths: Vec<String> = files.iter().map(|(p, _)| p.clone()).collect();
    let projects = cerag_projects::analyse(&paths, &project_files, &overrides);
    let mut report = cerag_link::link(store, &inputs, &manifests, &projects)
        .map_err(|e| IndexError::Corrupt(e.to_string()))?;
    report.table.flags = flags;
    let key =
        cerag_link::store_table(store, &report.table).map_err(|e| IndexError::Corrupt(e.to_string()))?;
    let mut cache_keys = report.cache.clone();
    cache_keys.sort();
    let cache = SegmentKey::of_content("cerag-link cache list v1", &cerag_cas::payload(&cache_keys)?);
    store.put(&cache, &cache_keys)?;
    let summary = cerag_link::stats::summary(&report.table);
    let summary_key = SegmentKey::of_content("cerag-link graph stats v1", &cerag_cas::payload(&summary)?);
    store.put(&summary_key, &summary)?;
    Ok(GraphReport {
        key,
        cache,
        summary_key,
        summary,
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
pub fn indexes(g: &GraphReport) -> [(String, Vec<String>); 3] {
    [
        (GRAPH_INDEX.to_string(), vec![g.key.to_hex()]),
        (GRAPH_CACHE_INDEX.to_string(), vec![g.cache.to_hex()]),
        (GRAPH_STATS_INDEX.to_string(), vec![g.summary_key.to_hex()]),
    ]
}

/// A generation's graph statistics summary, if it has one (GRA-083).
pub fn load_summary<S: SegmentStore>(
    store: &S,
    generation: &crate::GenerationRecord,
) -> Option<cerag_link::stats::Summary> {
    let key = generation
        .indexes
        .get(GRAPH_STATS_INDEX)
        .and_then(|v| v.first())
        .and_then(|h| SegmentKey::from_hex(h))?;
    store.get(&key).ok().flatten()
}

/// Alarms for a graph that changed far more than its files since `previous` (GRA-083).
pub fn regression_alarms<S: SegmentStore>(
    store: &S,
    previous: &crate::GenerationRecord,
    current: &cerag_link::stats::Summary,
) -> Vec<String> {
    match load_summary(store, previous) {
        Some(prev) => cerag_link::stats::alarms(&prev, current, &Default::default())
            .into_iter()
            .map(|a| format!("graph regression alarm against generation {}: {a}", previous.id))
            .collect(),
        None => Vec::new(),
    }
}

/// Loads a generation's link table, if it has one.
pub fn load<S: SegmentStore>(
    store: &S,
    generation: &crate::GenerationRecord,
) -> Result<Option<LinkTable>, IndexError> {
    let Some(mut table) = load_base(store, generation)? else {
        return Ok(None);
    };
    match crate::runtime::load(store, generation) {
        Ok(Some(layer)) => table = table.with_layer(&layer.edges),
        Ok(None) => {}
        Err(error) => tracing::warn!(generation = %generation.id, %error, "runtime evidence unavailable"),
    }
    match crate::services::load(store, generation) {
        Ok(Some(layer)) => table = layer.apply(table),
        Ok(None) => {}
        Err(error) => tracing::warn!(generation = %generation.id, %error, "service evidence unavailable"),
    }
    match crate::inference::load(store, generation) {
        Ok(Some(layer)) => table = layer.apply(table),
        Ok(None) => {}
        Err(error) => tracing::warn!(generation = %generation.id, %error, "inference evidence unavailable"),
    }
    Ok(Some(table))
}

/// Loads the static graph, preferring the precise graph when available.
pub fn load_base<S: SegmentStore>(
    store: &S,
    generation: &crate::GenerationRecord,
) -> Result<Option<LinkTable>, IndexError> {
    match crate::precise::load(store, generation) {
        Ok(Some(table)) => return Ok(Some(table)),
        Ok(None) => {}
        Err(error) => tracing::warn!(generation = %generation.id, %error, "precise graph unavailable"),
    }
    load_syntactic(store, generation)
}

/// Loads the generation's syntactic graph independently from its precise layer.
pub fn load_syntactic<S: SegmentStore>(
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

/// Publishes one immutable graph attachment at the indexed ref's current commit.
pub(crate) fn attach(
    index: &crate::Index,
    base: &crate::GenerationRecord,
    reference: &str,
    label: &str,
    domain: &str,
    layer: &impl serde::Serialize,
) -> Result<crate::GenerationRecord, IndexError> {
    use crate::store::{CatalogStore, adopt_if_same};
    let key = SegmentKey::of_content(domain, &cerag_cas::payload(layer)?);
    let keys = vec![key.to_hex()];
    if base.indexes.get(label) == Some(&keys) {
        return Ok(base.clone());
    }
    let state = index
        .catalog
        .resolve(&base.repo, reference)?
        .filter(|s| s.generation == base.id)
        .ok_or_else(|| IndexError::Corrupt("graph ref moved before attachment".into()))?;
    index.store.put(&key, layer)?;
    index.store.flush()?;
    let mut next = base.clone();
    next.parent = Some(base.id.clone());
    next.created_at_unix = crate::catalog::now();
    next.model_versions.insert(label.into(), key.to_hex());
    let mut indexes = base.indexes.clone();
    indexes.insert(label.into(), keys);
    let next = next.with_indexes(indexes);
    let publish = index.catalog.publish(&next, reference, Some(state.version));
    adopt_if_same(
        &index.catalog as &dyn CatalogStore,
        publish,
        &base.repo,
        reference,
        &next.id,
    )?;
    index
        .catalog
        .generation(&next.id)?
        .ok_or_else(|| IndexError::Corrupt("graph attachment vanished after publication".into()))
}
