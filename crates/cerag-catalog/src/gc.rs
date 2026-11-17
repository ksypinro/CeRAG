//! Garbage collection: mark from retained generations, sweep the rest after a grace period (INC-060).
//!
//! Retained generations are every ref's current generation, the last `keep` distinct generations in each
//! ref's history, and pinned ones. Their manifest nodes and file segments are marked; any other object
//! older than the grace period is deleted. The grace period protects an ingest in progress, whose
//! objects are written before its generation is published.

use crate::manifest::{self, Entry};
use crate::store::CatalogStore;
use crate::{IndexError, Result};
use cerag_cas::{SegmentKey, SegmentStore};
use std::collections::BTreeSet;
use std::time::{Duration, SystemTime};

/// Collection policy.
#[derive(Debug, Clone, Copy)]
pub struct GcPolicy {
    /// Generations kept per ref, counting the current one.
    pub keep: usize,
    /// Unreferenced objects younger than this are kept.
    pub grace: Duration,
}

impl Default for GcPolicy {
    fn default() -> Self {
        Self {
            keep: 5,
            grace: Duration::from_secs(3600),
        }
    }
}

/// What a collection did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Generations kept.
    pub retained: usize,
    /// Generation rows deleted.
    pub forgotten: Vec<String>,
    /// Objects marked live.
    pub marked: usize,
    /// Objects deleted.
    pub swept: usize,
    /// Unreferenced objects kept because they are younger than the grace period.
    pub young: usize,
}

/// Runs one collection, over any catalogue backend and segment store: the local index, or a server's
/// Postgres catalogue and object storage (BP-22).
pub fn collect<S: SegmentStore>(catalog: &dyn CatalogStore, store: &S, policy: GcPolicy) -> Result<GcReport> {
    let keep = catalog.retained(policy.keep.max(1))?;
    let forgotten = catalog.forget_except(&keep)?;
    let mut live: BTreeSet<SegmentKey> = BTreeSet::new();
    for id in &keep {
        let rec = catalog
            .generation(id)?
            .ok_or_else(|| IndexError::Corrupt(format!("retained generation {id} is missing")))?;
        referenced(store, &rec, &mut live)?;
    }
    let cutoff = SystemTime::now()
        .checked_sub(policy.grace)
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut report = GcReport {
        retained: keep.len(),
        forgotten,
        marked: live.len(),
        ..Default::default()
    };
    for (key, modified) in store.list()? {
        if live.contains(&key) {
            continue;
        }
        if modified > cutoff {
            report.young += 1;
        } else {
            store.delete(&key)?;
            report.swept += 1;
        }
    }
    Ok(report)
}

/// Every segment a generation refers to: its manifest tree, its files' segments, its indexes and the
/// link step's cache. What garbage collection keeps, and what storage is attributed by (BP-27).
pub fn referenced<S: SegmentStore>(
    store: &S,
    rec: &crate::GenerationRecord,
    live: &mut BTreeSet<SegmentKey>,
) -> Result<()> {
    let root = rec
        .root()
        .ok_or_else(|| IndexError::Corrupt(format!("generation {} has a malformed root", rec.id)))?;
    mark(store, &root, live)?;
    for (name, keys) in &rec.indexes {
        for k in keys {
            let key = SegmentKey::from_hex(k).ok_or_else(|| {
                IndexError::Corrupt(format!("generation {} has a malformed index key", rec.id))
            })?;
            live.insert(key);
            if name == crate::graph::GRAPH_CACHE_INDEX
                && let Some(list) = store.get::<Vec<SegmentKey>>(&key)?
            {
                live.extend(list);
            }
        }
    }
    Ok(())
}

fn mark<S: SegmentStore>(store: &S, node: &SegmentKey, live: &mut BTreeSet<SegmentKey>) -> Result<()> {
    if !live.insert(*node) {
        return Ok(()); // shared subtree already marked
    }
    let dir = store
        .get::<manifest::DirNode>(node)?
        .ok_or(IndexError::Manifest(manifest::ManifestError::MissingNode(*node)))?;
    for (_, entry) in dir.entries {
        match entry {
            Entry::Dir(k) => mark(store, &k, live)?,
            Entry::File(r) => live.extend(r.segments.iter().map(|(_, k)| *k)),
        }
    }
    Ok(())
}
