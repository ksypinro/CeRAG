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

/// Segment name for a blob's facts in [`FileRecord::segments`] (BP-08).
pub const FACTS_SEGMENT: &str = "facts";

/// Parse jobs are run in batches of at most this many bytes or files.
const PARSE_BATCH_BYTES: usize = 32 << 20;
const PARSE_BATCH_FILES: usize = 256;

/// Files waiting to be parsed: (index into the file list, segment key, job).
#[derive(Default)]
struct ParseBatch {
    jobs: Vec<(usize, SegmentKey, cerag_parse::Job)>,
    bytes: usize,
}

impl ParseBatch {
    fn push(&mut self, file: usize, key: SegmentKey, job: cerag_parse::Job) {
        self.bytes += job.bytes.len();
        self.jobs.push((file, key, job));
    }

    /// Parses the batch, stores each fact segment and attaches it to its file.
    fn flush<S: SegmentStore>(
        &mut self,
        store: &S,
        isolation: &cerag_parse::Isolation,
        files: &mut [(String, FileRecord)],
        stats: &mut Stats,
        warnings: &mut Vec<String>,
    ) -> Result<()> {
        if self.jobs.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(&mut self.jobs);
        self.bytes = 0;
        let (meta, jobs): (Vec<(usize, SegmentKey)>, Vec<cerag_parse::Job>) =
            batch.into_iter().map(|(i, k, j)| ((i, k), j)).unzip();
        let results = cerag_parse::run(isolation, jobs);
        for ((i, key), result) in meta.into_iter().zip(results) {
            match result {
                Ok(facts) => {
                    stats.symbols += facts.outline.len() as u64;
                    stats.parse_errors += u64::from(facts.parse_status.error_count);
                    store.put(&key, &facts)?;
                    files[i].1.segments.push((FACTS_SEGMENT.to_string(), key));
                    files[i].1.segments.sort();
                }
                Err(e) => {
                    stats.parse_failures += 1;
                    if warnings.len() < 100 {
                        warnings.push(format!("{}: not parsed: {e}", files[i].0));
                    }
                }
            }
        }
        Ok(())
    }
}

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
    /// Where parsing runs (BP-08). The CLI uses sandboxed worker processes; tests run in process.
    pub isolation: cerag_parse::Isolation,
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

/// Overwrites each secret range with `*`, keeping its length and its line breaks, so facts extracted
/// from the result keep exact offsets and line numbers but can never contain a secret (C-05, SEC-034).
pub fn mask_secrets(bytes: &mut [u8], ranges: &[(usize, usize)]) {
    let n = bytes.len();
    for &(s, e) in ranges {
        for b in bytes.iter_mut().take(e.min(n)).skip(s) {
            if *b != b'\n' && *b != b'\r' {
                *b = b'*';
            }
        }
    }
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
    let registry = cerag_parse::Registry::builtin();
    let overrides = cerag_parse::Overrides::from_gitattributes(&inputs.gitattributes);
    let mut parse = ParseBatch::default();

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
        let mut text_encoding = false;
        let mut fresh: Option<Vec<u8>> = None;
        let mut secret_mask: Vec<(usize, usize)> = Vec::new();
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
                    fresh = Some(bytes);
                    b
                }
            };
            text_encoding = matches!(
                blob.scan.encoding,
                cerag_classify::Encoding::Utf8 | cerag_classify::Encoding::Utf8Bom
            );
            // Secret ranges are offsets into the decoded text; after a byte-order mark the blob is 3 bytes ahead.
            let shift = if blob.scan.encoding == cerag_classify::Encoding::Utf8Bom {
                3
            } else {
                0
            };
            secret_mask = blob
                .scan
                .secrets
                .iter()
                .map(|s| (s.start as usize + shift, s.end as usize + shift))
                .collect();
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

        // Facts (BP-08): files whose content may be read, in UTF-8, in a known language or a host
        // format with embedded languages.
        let mut language = None;
        if text_encoding
            && decision.classes.policy().content
            && matches!(mode, FileMode::Regular | FileMode::Executable)
        {
            let host = cerag_parse::embedded::Host::of(&e.path);
            let head = if registry.needs_content(&e.path, &overrides) && host.is_none() && fresh.is_none() {
                Some(repo.read_blob(&e.oid, hard_cap)?)
            } else {
                None
            };
            let lang = registry.detect(&e.path, fresh.as_deref().or(head.as_deref()), &overrides);
            if let Some(extractor) = cerag_parse::extractor_for(&e.path, lang) {
                let name = lang
                    .map(|l| l.name.clone())
                    .unwrap_or_else(|| host.map(|h| h.name().to_string()).unwrap_or_default());
                // The classifier's rules decide which ranges are masked, so they are part of the key.
                let extractor = format!("{extractor};{}", cerag_classify::extractor_id());
                let key = SegmentKey::derive(
                    &e.oid,
                    &name,
                    FACTS_SEGMENT,
                    cerag_facts::FACTS_VERSION,
                    &extractor,
                );
                *stats.languages.entry(name.clone()).or_default() += 1;
                language = Some(name);
                if store.contains(&key)? {
                    segments.push((FACTS_SEGMENT.to_string(), key));
                } else {
                    let mut bytes = match fresh.take().or(head) {
                        Some(b) => b,
                        None => repo.read_blob(&e.oid, hard_cap)?,
                    };
                    mask_secrets(&mut bytes, &secret_mask);
                    // Outline only for oversize, generated and vendored files (ING-011, ING-014).
                    let occurrences = !decision
                        .classes
                        .any(class::OVERSIZE | class::GENERATED | class::MINIFIED | class::VENDORED);
                    parse.push(
                        files.len(),
                        key,
                        cerag_parse::Job {
                            path: e.path.clone(),
                            language: lang.map(|l| l.name.clone()),
                            bytes,
                            occurrences,
                            timeout_ms: 2_000,
                        },
                    );
                }
            }
        }
        files.push((
            e.path,
            FileRecord {
                blob_oid: e.oid,
                size: e.size,
                mode,
                class_flags: decision.classes.0,
                reasons: decision.reasons,
                language,
                segments,
            },
        ));
        if parse.bytes > PARSE_BATCH_BYTES || parse.jobs.len() >= PARSE_BATCH_FILES {
            parse.flush(store, &opts.isolation, &mut files, &mut stats, &mut warnings)?;
        }
    }
    parse.flush(store, &opts.isolation, &mut files, &mut stats, &mut warnings)?;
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
        layers: {
            let mut l = manifest_only_layers();
            l.insert("facts".into(), crate::generation::LayerState::Ready);
            l
        },
        extractor_set: format!(
            "{};facts/{}",
            cerag_classify::extractor_id(),
            cerag_parse::Registry::builtin().hash()
        ),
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
