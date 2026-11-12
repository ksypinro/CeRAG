//! Ingesting a commit into a generation (ING-001 to ING-007).
//!
//! Resolve the revision, list its tree, drop unsafe paths, record every file with its blob ID, mode and
//! size, build the manifest, then publish the generation and move the ref in one transaction. Nothing is
//! checked out and no repository configuration runs. Ingesting the same commit with the same settings
//! twice gives the same manifest and the same generation ID, and leaves the ref where it was.

use crate::catalog::{Catalog, RefState};
use crate::generation::{GenerationKind, GenerationRecord, NewGeneration, Stats, manifest_only_layers};
use crate::manifest::{self, FileMode, FileRecord, LFS_POINTER};
use crate::{IndexError, Result};
use cerag_cas::SegmentStore;
use cerag_git::{EntryKind, Repo, UnsafePath, check_path, is_lfs_pointer};
use std::collections::BTreeMap;

/// Ingest settings.
#[derive(Debug, Clone)]
pub struct IngestOptions {
    /// Repository name in the catalogue.
    pub repo_name: String,
    /// Revision to ingest: a branch, tag or commit.
    pub rev: String,
    /// The catalogue ref to move, for example `refs/heads/main`.
    pub ref_name: String,
    /// Hash of the configuration that affects the index.
    pub config_hash: String,
    /// Hash of the extractor versions.
    pub extractor_set: String,
}

/// What an ingest did.
#[derive(Debug, Clone)]
pub struct IngestReport {
    /// The generation now at the ref.
    pub generation: GenerationRecord,
    /// The ref state after the ingest.
    pub ref_state: RefState,
    /// Whether the ref moved (false when it already pointed at this generation).
    pub moved: bool,
    /// Paths dropped as unsafe, with the reason (ING-083).
    pub skipped: Vec<(String, UnsafePath)>,
}

/// Blobs below this size are probed for Git LFS pointers.
const LFS_PROBE_BYTES: u64 = 1024;

/// Ingests one revision.
pub fn ingest<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &Catalog,
    opts: &IngestOptions,
) -> Result<IngestReport> {
    ingest_with(repo, store, catalog, opts, |_| Ok(()))
}

/// [`ingest`] with a hook run inside the publish transaction (tests inject crashes with it).
pub fn ingest_with<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &Catalog,
    opts: &IngestOptions,
    before_commit: impl FnOnce(&str) -> std::result::Result<(), crate::catalog::CatalogError>,
) -> Result<IngestReport> {
    let span = cerag_telemetry::spans::internal("index", "publish");
    let _enter = span.enter();
    let commit = repo.resolve(&opts.rev)?;
    let entries = repo.ls_tree(&commit)?;
    let mut stats = Stats::default();
    let mut skipped = Vec::new();
    let mut files = Vec::with_capacity(entries.len());
    for e in entries {
        if let Err(why) = check_path(&e.path) {
            stats.skipped_paths += 1;
            tracing::warn!(reason = ?why, "skipping unsafe path");
            skipped.push((e.path, why));
            continue;
        }
        let mode = match e.kind {
            EntryKind::File => FileMode::Regular,
            EntryKind::Executable => FileMode::Executable,
            EntryKind::Symlink => FileMode::Symlink,
            EntryKind::Submodule => FileMode::Submodule,
        };
        let mut class_flags = 0;
        let probe = matches!(mode, FileMode::Regular | FileMode::Executable) && e.size < LFS_PROBE_BYTES;
        if mode == FileMode::Submodule {
            stats.submodules += 1;
        } else if probe && is_lfs_pointer(&repo.read_blob(&e.oid, LFS_PROBE_BYTES)?) {
            class_flags |= LFS_POINTER;
            stats.lfs_pointers += 1;
        }
        stats.files += 1;
        stats.bytes += e.size;
        files.push((
            e.path,
            FileRecord {
                blob_oid: e.oid,
                size: e.size,
                mode,
                class_flags,
                language: None,
                segments: Vec::new(),
            },
        ));
    }
    let root = manifest::build(store, files)?;

    let current = catalog.resolve(&opts.repo_name, &opts.ref_name)?;
    let rec = GenerationRecord::new(NewGeneration {
        repo: opts.repo_name.clone(),
        commit: commit.clone(),
        parent: current.as_ref().map(|s| s.generation.clone()),
        kind: GenerationKind::Base,
        root_manifest: root,
        layers: manifest_only_layers(),
        extractor_set: opts.extractor_set.clone(),
        config_hash: opts.config_hash.clone(),
        model_versions: BTreeMap::new(),
        stats,
        created_at_unix: crate::catalog::now(),
    });
    let state = catalog.publish_with(
        &rec,
        &opts.ref_name,
        current.as_ref().map(|s| s.version),
        before_commit,
    )?;
    catalog.observe(&opts.repo_name, &opts.ref_name, &commit)?;
    let moved = current
        .as_ref()
        .map(|s| s.generation != state.generation)
        .unwrap_or(true);
    let generation = catalog
        .generation(&state.generation)?
        .ok_or_else(|| IndexError::Corrupt("published generation vanished".into()))?;
    if moved {
        cerag_telemetry::emit(&cerag_telemetry::Event::GenerationPublished {
            repo: opts.repo_name.clone(),
            generation: generation.id.clone(),
            files: generation.stats.files,
            lag_s: None,
        });
    }
    Ok(IngestReport {
        generation,
        ref_state: state,
        moved,
        skipped,
    })
}
