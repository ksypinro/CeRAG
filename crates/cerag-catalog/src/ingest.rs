//! Ingesting a commit into a generation (ING-001 to ING-007, ING-010 to ING-014, ING-080 to ING-084).
//!
//! 1. Resolve the revision and list its tree. Nothing is checked out and no repository configuration runs.
//! 2. Drop unsafe paths (ING-083).
//! 3. Read the commit's own `.cerag.yaml`, `.ceragignore` and `.gitattributes` files and build the path
//!    classifier from them (ING-010).
//! 4. For each file whose content may be read, load its scan segment or, for a blob not seen before,
//!    read it (up to the hard cap), scan it and store the scan. Scans are keyed by blob ID and rules
//!    hash, so unchanged files are never re-read.
//! 5. Classify, and record classes and the rule behind each in the manifest (ING-012).
//! 6. Build the manifest, then publish the generation and move the ref in one transaction.
//!
//! Ingesting the same commit with the same settings twice gives the same manifest and the same
//! generation ID, and leaves the ref where it was.

use crate::catalog::{Catalog, RefState};
use crate::generation::{GenerationKind, GenerationRecord, NewGeneration, Stats, manifest_only_layers};
use crate::manifest::{self, FileMode, FileRecord};
use crate::{IndexError, Result};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_classify::class::{self, ClassSet};
use cerag_classify::path::{Decision, decide};
use cerag_classify::{PathClassifier, RepoInputs, Rules, SCAN_VERSION, ScanResult};
use cerag_git::{EntryKind, Repo, TreeEntry, UnsafePath, check_path, is_lfs_pointer};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Segment name for a blob's scan in [`FileRecord::segments`].
pub const SCAN_SEGMENT: &str = "classify.scan";

/// Blobs below this size that are binary by name are probed for Git LFS pointers.
const LFS_PROBE_BYTES: u64 = 1024;

/// Repository control files read from the commit are capped at this size.
const CONTROL_FILE_CAP: u64 = 1 << 20;

/// Ingest settings.
#[derive(Debug, Clone)]
pub struct IngestOptions {
    /// Repository name in the catalogue.
    pub repo_name: String,
    /// Revision to ingest: a branch, tag or commit.
    pub rev: String,
    /// The catalogue ref to move, for example `refs/heads/main`.
    pub ref_name: String,
    /// Hash of index-affecting settings outside the repository (flags, tenant policy).
    pub config_hash: String,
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
    /// Blobs scanned in this run (the rest were reused from earlier scans).
    pub scanned: u64,
    /// Problems that did not stop the ingest, such as an invalid `.cerag.yaml`.
    pub warnings: Vec<String>,
}

/// A blob's scan as stored in the segment store.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlobScan {
    /// The blob is a Git LFS pointer (ING-007).
    pub lfs_pointer: bool,
    /// The scan.
    pub scan: ScanResult,
}

/// The scan segment key for a blob under the built-in rules.
pub fn scan_key(blob_oid: &str) -> SegmentKey {
    SegmentKey::derive(
        blob_oid,
        "blob",
        "classify.scan",
        SCAN_VERSION,
        Rules::builtin().hash(),
    )
}

/// Ingests one revision.
pub fn ingest<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &Catalog,
    opts: &IngestOptions,
) -> Result<IngestReport> {
    ingest_with(repo, store, catalog, opts, |_| Ok(()))
}

fn read_control(repo: &Repo, e: &TreeEntry, warnings: &mut Vec<String>) -> Option<String> {
    if e.size > CONTROL_FILE_CAP || e.kind == EntryKind::Symlink || e.kind == EntryKind::Submodule {
        warnings.push(format!("{}: ignored (too large or not a regular file)", e.path));
        return None;
    }
    match repo.read_blob(&e.oid, CONTROL_FILE_CAP) {
        Ok(b) => Some(String::from_utf8_lossy(&b).into_owned()),
        Err(err) => {
            warnings.push(format!("{}: {err}", e.path));
            None
        }
    }
}

fn repo_inputs(repo: &Repo, entries: &[TreeEntry], warnings: &mut Vec<String>) -> (RepoInputs, String) {
    let mut inputs = RepoInputs::default();
    let mut config_oid = "none".to_string();
    for e in entries.iter().filter(|e| check_path(&e.path).is_ok()) {
        if e.path == cerag_core::config::FILE_NAME {
            config_oid = e.oid.clone();
            if let Some(text) = read_control(repo, e, warnings) {
                match cerag_core::config::parse_yaml(&text) {
                    Ok(cfg) => inputs.config = cfg,
                    Err(err) => warnings.push(format!("{}: invalid, using defaults: {err}", e.path)),
                }
            }
        } else if e.path == ".ceragignore" {
            inputs.ceragignore = read_control(repo, e, warnings);
        } else if e.path == ".gitattributes" || e.path.ends_with("/.gitattributes") {
            let dir = &e.path[..e.path.len() - ".gitattributes".len()];
            if let Some(text) = read_control(repo, e, warnings) {
                inputs.gitattributes.push((dir.to_string(), text));
            }
        }
    }
    (inputs, config_oid)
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
    let mut warnings = Vec::new();
    let (inputs, config_oid) = repo_inputs(repo, &entries, &mut warnings);
    let pc = match PathClassifier::new(&inputs) {
        Ok(pc) => pc,
        Err(e) => {
            warnings.push(format!("classification inputs invalid, using defaults: {e}"));
            PathClassifier::new(&RepoInputs::default()).map_err(|e| IndexError::Corrupt(e.to_string()))?
        }
    };
    let hard_cap = pc.limits().hard_cap;

    let mut stats = Stats::default();
    let mut skipped = Vec::new();
    let mut scanned = 0u64;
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
        let cands = pc.path_candidates(&e.path);
        let mut segments = Vec::new();
        let decision: Decision = if matches!(mode, FileMode::Symlink | FileMode::Submodule) {
            // A link target or a commit pointer: recorded, never read as content.
            if mode == FileMode::Submodule {
                stats.submodules += 1;
            }
            decide(&cands)
        } else if pc.wants_content(&cands, e.size) {
            let key = scan_key(&e.oid);
            let blob = match store.get::<BlobScan>(&key)? {
                Some(b) => b,
                None => {
                    let bytes = repo.read_blob(&e.oid, hard_cap)?;
                    let b = BlobScan {
                        lfs_pointer: is_lfs_pointer(&bytes),
                        scan: cerag_classify::scan(&bytes),
                    };
                    store.put(&key, &b)?;
                    scanned += 1;
                    b
                }
            };
            segments.push((SCAN_SEGMENT.to_string(), key));
            let mut d = pc.classify(&e.path, e.size, Some(&blob.scan));
            if blob.lfs_pointer {
                d.classes.0 |= class::LFS_POINTER;
                d.reasons
                    .push(("lfs-pointer".into(), "content.lfs-pointer".into()));
                stats.lfs_pointers += 1;
            }
            stats.secret_findings += blob.scan.secrets.len() as u64;
            stats.unicode_flags += u64::from(blob.scan.unicode_total);
            d
        } else {
            let mut d = pc.classify(&e.path, e.size, None);
            // LFS pointers usually carry binary extensions; probe small binary-by-name blobs (ING-007).
            if d.classes.has(class::BINARY)
                && !d.classes.any(class::IGNORED | class::SENSITIVE)
                && e.size < LFS_PROBE_BYTES
                && is_lfs_pointer(&repo.read_blob(&e.oid, LFS_PROBE_BYTES)?)
            {
                d.classes.0 |= class::LFS_POINTER;
                d.reasons
                    .push(("lfs-pointer".into(), "content.lfs-pointer".into()));
                stats.lfs_pointers += 1;
            }
            d
        };
        for &(bit, name) in class::NAMES {
            if decision.classes.has(bit) {
                *stats.classes.entry(name.to_string()).or_default() += 1;
            }
        }
        stats.files += 1;
        stats.bytes += e.size;
        files.push((
            e.path,
            FileRecord {
                blob_oid: e.oid,
                size: e.size,
                mode,
                class_flags: decision.classes.0,
                reasons: decision.reasons,
                language: None,
                segments,
            },
        ));
    }
    let root = manifest::build(store, files)?;

    let mut h = blake3::Hasher::new_derive_key("cerag ingest config hash v1");
    for part in [opts.config_hash.as_str(), config_oid.as_str()] {
        h.update(&(part.len() as u64).to_le_bytes());
        h.update(part.as_bytes());
    }
    let config_hash = h.finalize().to_hex()[..16].to_string();

    let current = catalog.resolve(&opts.repo_name, &opts.ref_name)?;
    let rec = GenerationRecord::new(NewGeneration {
        repo: opts.repo_name.clone(),
        commit: commit.clone(),
        parent: current.as_ref().map(|s| s.generation.clone()),
        kind: GenerationKind::Base,
        root_manifest: root,
        layers: manifest_only_layers(),
        extractor_set: cerag_classify::extractor_id(),
        config_hash,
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
        scanned,
        warnings,
    })
}

/// The classes of a file record.
pub fn classes(rec: &FileRecord) -> ClassSet {
    ClassSet(rec.class_flags)
}
