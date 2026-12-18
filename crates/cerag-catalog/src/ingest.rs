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

/// Segment name for a file whose parse failed repeatedly and is skipped (INC-054). Its key names the
/// failure marker; the file keeps its scan and classification.
pub const QUARANTINE_SEGMENT: &str = "quarantined";

/// A file is quarantined after this many failed parses of the same blob with the same extractor.
pub const QUARANTINE_AFTER: u32 = 2;

/// A recorded parse failure (INC-054).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParseFailure {
    /// The path it failed at.
    pub path: String,
    /// Which attempt.
    pub attempt: u32,
    /// The error, one line.
    pub error: String,
}

/// The key of the `attempt`-th failure marker for a facts segment key.
pub fn failure_key(facts: &SegmentKey, attempt: u32) -> SegmentKey {
    SegmentKey::derive(&facts.to_hex(), "facts", "parse.failure", attempt, "")
}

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
                    // Record the attempt; after QUARANTINE_AFTER the file is skipped (INC-054).
                    let attempt = (1..=QUARANTINE_AFTER)
                        .find(|n| !store.contains(&failure_key(&key, *n)).unwrap_or(true))
                        .unwrap_or(QUARANTINE_AFTER);
                    let error = e.to_string();
                    store.put(
                        &failure_key(&key, attempt),
                        &ParseFailure {
                            path: files[i].0.clone(),
                            attempt,
                            error: error.lines().next().unwrap_or("").chars().take(200).collect(),
                        },
                    )?;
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
    /// The link step, when it ran (not when an identical generation's graph was reused).
    pub graph: Option<crate::graph::GraphReport>,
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

/// Segment name for a blob's chunks ([`cerag_chunk::ChunkSet`]) in [`FileRecord::segments`] (BP-28).
pub const CHUNKS_SEGMENT: &str = "chunks";

/// Documentation chunked at headings (RET-031).
fn is_markdown(path: &str) -> bool {
    let p = path.to_ascii_lowercase();
    [".md", ".markdown", ".mdx", ".rst", ".adoc"]
        .iter()
        .any(|e| p.ends_with(e))
}

/// Segment name for a blob's lexical document in [`FileRecord::segments`] (BP-09).
pub const LEXICAL_SEGMENT: &str = "lexical";

/// Domain for lexical shard keys.
pub const SHARD_DOMAIN: &str = "cerag lexical shard v1";

/// A file's decoded text with its secret ranges masked, from its stored scan. `None` when the file is
/// not text or was never scanned.
pub fn masked_text<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    blob_oid: &str,
    hard_cap: u64,
) -> Result<Option<String>> {
    let Some(scan) = store.get::<BlobScan>(&scan_key(blob_oid))? else {
        return Ok(None);
    };
    if !scan.scan.complete {
        return Ok(None);
    }
    let bytes = repo.read_blob(blob_oid, hard_cap)?;
    let (_, text) = cerag_classify::decode(&bytes);
    let Some(text) = text else { return Ok(None) };
    if text.len() as u64 != scan.scan.text_len {
        return Ok(None);
    }
    let mut b = text.into_owned().into_bytes();
    mask_secrets(
        &mut b,
        &scan
            .scan
            .secrets
            .iter()
            .map(|s| (s.start as usize, s.end as usize))
            .collect::<Vec<_>>(),
    );
    Ok(Some(String::from_utf8_lossy(&b).into_owned()))
}

/// Computes (or reuses) each indexable file's lexical document, attaches it to the file, and returns
/// the shard inputs: every file except ignored ones, with its document when content may be indexed.
pub(crate) fn lexical_docs<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    files: &mut [(String, FileRecord)],
    hard_cap: u64,
) -> Result<Vec<(cerag_lexical::DocMeta, Option<SegmentKey>)>> {
    use cerag_classify::class::Lexical;
    let mut out = Vec::with_capacity(files.len());
    for (path, rec) in files.iter_mut() {
        let classes = ClassSet(rec.class_flags);
        let policy = classes.policy();
        if policy.lexical == Lexical::None {
            continue;
        }
        let facts_key = rec
            .segments
            .iter()
            .find(|(n, _)| n == FACTS_SEGMENT)
            .map(|(_, k)| *k);
        let facts: Option<cerag_facts::FactSegment> = match facts_key {
            Some(k) => store.get(&k)?,
            None => None,
        };
        let meta = cerag_lexical::DocMeta {
            path: path.clone(),
            blob: rec.blob_oid.clone(),
            classes: rec.class_flags,
            language: rec.language.clone(),
            tier: facts.as_ref().map(|f| f.tier).unwrap_or(3),
            lines: facts.as_ref().map(|f| f.line_table.len() as u32).unwrap_or(0),
        };
        let content = matches!(policy.lexical, Lexical::Full | Lexical::Outline);
        if !content {
            out.push((meta, None)); // path only
            continue;
        }
        let outline_only = policy.lexical == Lexical::Outline;
        let variant = format!(
            "{};{};{}",
            facts_key.map(|k| k.to_hex()).unwrap_or_else(|| "none".into()),
            cerag_classify::extractor_id(),
            if outline_only { "outline" } else { "full" }
        );
        let variant = format!("{variant};chunks/{}", cerag_chunk::CHUNKER_VERSION);
        let key = SegmentKey::derive(
            &rec.blob_oid,
            "lexical",
            LEXICAL_SEGMENT,
            cerag_lexical::LEX_VERSION,
            &variant,
        );
        // The file's chunks (RET-030, RET-031), once per blob, chunker and facts.
        let chunks_key = (!outline_only).then(|| {
            SegmentKey::derive(
                &rec.blob_oid,
                "chunks",
                CHUNKS_SEGMENT,
                cerag_chunk::CHUNKER_VERSION,
                &variant,
            )
        });
        let need_doc = !store.contains(&key)?;
        let need_chunks = match &chunks_key {
            Some(k) => !store.contains(k)?,
            None => false,
        };
        if need_doc || need_chunks {
            let text = if outline_only {
                Some(String::new())
            } else {
                masked_text(repo, store, &rec.blob_oid, hard_cap)?
            };
            let Some(text) = text else {
                out.push((meta, None));
                continue;
            };
            let set = chunks_key.map(|_| {
                cerag_chunk::chunk_set(
                    &rec.blob_oid,
                    text.as_bytes(),
                    facts.as_ref(),
                    is_markdown(path),
                    &cerag_chunk::Sizes::default(),
                )
            });
            if let (Some(k), Some(set)) = (&chunks_key, &set)
                && need_chunks
            {
                store.put(k, set)?;
            }
            if need_doc {
                // The header field: what situates each chunk, without the path (already a field).
                let header: String = set
                    .as_ref()
                    .map(|set| {
                        set.chunks
                            .iter()
                            .map(|c| cerag_chunk::Header::of(path, set, c).indexed())
                            .collect()
                    })
                    .unwrap_or_default();
                let doc = cerag_lexical::lex_doc_with_header(&text, facts.as_ref(), &header);
                store.put(&key, &doc)?;
            }
        }
        rec.segments.push((LEXICAL_SEGMENT.to_string(), key));
        if let Some(k) = chunks_key {
            rec.segments.push((CHUNKS_SEGMENT.to_string(), k));
        }
        rec.segments.sort();
        out.push((meta, Some(key)));
    }
    Ok(out)
}

/// Builds the generation's lexical shards and returns their keys (hex).
fn build_shards<S: SegmentStore>(
    store: &S,
    inputs: Vec<(cerag_lexical::DocMeta, Option<SegmentKey>)>,
) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    let mut inputs = inputs;
    inputs.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    for chunk in inputs.chunks(cerag_lexical::index::SHARD_DOCS) {
        let mut b = cerag_lexical::ShardBuilder::default();
        for (meta, key) in chunk {
            let doc = match key {
                Some(k) => store.get::<cerag_lexical::LexDoc>(k)?.ok_or_else(|| {
                    IndexError::Corrupt(format!("lexical document for {} is missing", meta.path))
                })?,
                None => cerag_lexical::lex_doc("", None),
            };
            b.add(meta.clone(), doc);
        }
        let shard = b.build();
        let key = SegmentKey::of_content(SHARD_DOMAIN, &cerag_cas::payload(&shard)?);
        if !store.contains(&key)? {
            store.put(&key, &shard)?;
        }
        keys.push(key.to_hex());
    }
    Ok(keys)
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

pub(crate) fn repo_inputs(
    repo: &Repo,
    entries: &[TreeEntry],
    warnings: &mut Vec<String>,
) -> (RepoInputs, String) {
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

/// Per-file results of classification, scanning and parsing.
pub(crate) struct Processed {
    pub(crate) files: Vec<(String, FileRecord)>,
    pub(crate) stats: Stats,
    pub(crate) warnings: Vec<String>,
    pub(crate) skipped: Vec<(String, UnsafePath)>,
    pub(crate) scanned: u64,
    pub(crate) hard_cap: u64,
}

/// Classifies, scans and parses tree entries (reusing every cached segment), returning file records.
pub(crate) fn process_entries<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    entries: Vec<TreeEntry>,
    inputs: &RepoInputs,
    isolation: &cerag_parse::Isolation,
    mut warnings: Vec<String>,
) -> Result<Processed> {
    let pc = match PathClassifier::new(inputs) {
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
                let quarantine = failure_key(&key, QUARANTINE_AFTER);
                if store.contains(&key)? {
                    segments.push((FACTS_SEGMENT.to_string(), key));
                } else if store.contains(&quarantine)? {
                    // Failed repeatedly: skipped, with a visible marker; never blocks publication.
                    stats.quarantined += 1;
                    segments.push((QUARANTINE_SEGMENT.to_string(), quarantine));
                    segments.sort();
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
            parse.flush(store, isolation, &mut files, &mut stats, &mut warnings)?;
        }
    }
    parse.flush(store, isolation, &mut files, &mut stats, &mut warnings)?;
    Ok(Processed {
        files,
        stats,
        warnings,
        skipped,
        scanned,
        hard_cap,
    })
}

/// [`ingest`] with a hook run inside the publish transaction (tests inject crashes with it).
pub fn ingest_with<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &Catalog,
    opts: &IngestOptions,
    before_commit: impl FnOnce(&str) -> std::result::Result<(), crate::catalog::CatalogError>,
) -> Result<IngestReport> {
    ingest_core(repo, store, catalog, opts, |rec, expect| {
        catalog.publish_with(rec, &opts.ref_name, expect, before_commit)
    })
}

/// Ingests one revision into any catalogue backend: SQLite, or Postgres on servers (BP-22).
pub fn ingest_into<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::store::CatalogStore,
    opts: &IngestOptions,
) -> Result<IngestReport> {
    ingest_core(repo, store, catalog, opts, |rec, expect| {
        catalog.publish(rec, &opts.ref_name, expect)
    })
}

/// The first step of a bulk change (BP-26, INC-084): publishes the revision with its lexical layer
/// ready and its graph layer pending, skipping the link step. A following [`ingest_into`] of the same
/// revision reuses the lexical shards and adds the graph.
pub fn ingest_lexical_first<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::store::CatalogStore,
    opts: &IngestOptions,
) -> Result<IngestReport> {
    ingest_stage(repo, store, catalog, opts, true, None, |rec, expect| {
        catalog.publish(rec, &opts.ref_name, expect)
    })
}

/// Ingests one revision keeping only the paths `keep` accepts: the index of one path-level audience
/// (SEC-025, BP-55). Every layer (files, lexical shards, facts, graph) is built from those paths alone,
/// so nothing outside them can be searched, linked, counted or summarised from this generation.
/// Control files outside them (`.gitattributes`, `.ceragignore` below a hidden directory) are not read
/// either.
pub fn ingest_audience<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::store::CatalogStore,
    opts: &IngestOptions,
    keep: &dyn Fn(&str) -> bool,
) -> Result<IngestReport> {
    ingest_stage(repo, store, catalog, opts, false, Some(keep), |rec, expect| {
        catalog.publish(rec, &opts.ref_name, expect)
    })
}

fn ingest_core<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::store::CatalogStore,
    opts: &IngestOptions,
    publish: impl FnOnce(
        &GenerationRecord,
        Option<i64>,
    ) -> std::result::Result<crate::catalog::RefState, crate::catalog::CatalogError>,
) -> Result<IngestReport> {
    ingest_stage(repo, store, catalog, opts, false, None, publish)
}

fn ingest_stage<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::store::CatalogStore,
    opts: &IngestOptions,
    lexical_only: bool,
    keep: Option<&dyn Fn(&str) -> bool>,
    publish: impl FnOnce(
        &GenerationRecord,
        Option<i64>,
    ) -> std::result::Result<crate::catalog::RefState, crate::catalog::CatalogError>,
) -> Result<IngestReport> {
    let span = cerag_telemetry::spans::internal("index", "publish");
    let _enter = span.enter();
    let commit = repo.resolve(&opts.rev)?;
    let mut entries = repo.ls_tree(&commit)?;
    if let Some(keep) = keep {
        entries.retain(|e| keep(&e.path));
    }
    let mut warnings = Vec::new();
    let (inputs, config_oid) = repo_inputs(repo, &entries, &mut warnings);
    let Processed {
        mut files,
        stats,
        mut warnings,
        skipped,
        scanned,
        hard_cap,
    } = process_entries(repo, store, entries, &inputs, &opts.isolation, warnings)?;
    let lexical_inputs = lexical_docs(repo, store, &mut files, hard_cap)?;
    let link_files = files.clone();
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
            l.insert(
                "graph".into(),
                if lexical_only {
                    crate::generation::LayerState::Pending
                } else {
                    crate::generation::LayerState::Ready
                },
            );
            l
        },
        extractor_set: format!(
            "{};facts/{};link/{}.{}",
            cerag_classify::extractor_id(),
            cerag_parse::Registry::builtin().hash(),
            cerag_link::LINK_VERSION,
            cerag_link::table::TABLE_VERSION
        ),
        config_hash,
        model_versions: BTreeMap::new(),
        stats,
        created_at_unix: crate::catalog::now(),
    });
    // The lexical layer is derived from the manifest: reuse an existing generation's shards, or build.
    let probe = rec
        .clone()
        .with_indexes(BTreeMap::from([("lexical".to_string(), Vec::new())]));
    let existing = catalog.generation(&probe.id)?;
    // A lexical-first generation of the same tree at the ref (a bulk change's first step) has them too.
    let staged = current
        .as_ref()
        .and_then(|s| catalog.generation(&s.generation).ok().flatten())
        .filter(|g| {
            g.commit == commit
                && g.root_manifest == rec.root_manifest
                && g.extractor_set == rec.extractor_set
                && g.indexes.contains_key("lexical")
        });
    let shards = match (&existing, &staged) {
        (Some(e), _) if e.indexes.contains_key("lexical") => e.indexes["lexical"].clone(),
        (_, Some(g)) => g.indexes["lexical"].clone(),
        _ => build_shards(store, lexical_inputs)?,
    };
    // The graph layer (BP-14): reused from an identical generation, else linked (incrementally).
    let mut graph_report = None;
    let graph: Vec<(String, Vec<String>)> = match &existing {
        _ if lexical_only => Vec::new(),
        Some(e) if e.indexes.contains_key(crate::graph::GRAPH_INDEX) => [
            crate::graph::GRAPH_INDEX,
            crate::graph::GRAPH_CACHE_INDEX,
            crate::graph::GRAPH_STATS_INDEX,
        ]
        .iter()
        .filter_map(|k| e.indexes.get(*k).map(|v| (k.to_string(), v.clone())))
        .collect(),
        _ => {
            let span = cerag_telemetry::spans::internal("index", "link");
            let _e = span.enter();
            let g = crate::graph::build(repo, store, &link_files)?;
            tracing::debug!(
                files = g.stats.files,
                edges = g.stats.edges,
                resolved_files = g.resolved_files,
                ms = g.elapsed.as_millis() as u64,
                "linked"
            );
            // Regression alarms against the ref's previous generation (GRA-083).
            if let Some(prev) = current
                .as_ref()
                .and_then(|s| catalog.generation(&s.generation).ok().flatten())
            {
                for a in crate::graph::regression_alarms(store, &prev, &g.summary) {
                    tracing::warn!(alarm = %a, "graph statistics");
                    warnings.push(a);
                }
            }
            let entries = crate::graph::indexes(&g).to_vec();
            graph_report = Some(g);
            entries
        }
    };
    let mut indexes = BTreeMap::from([("lexical".to_string(), shards)]);
    indexes.extend(graph);
    let rec = rec.with_indexes(indexes);
    // Re-indexing an unchanged commit must not move a ref back from its precise successor.
    let rec = staged
        .filter(|g| {
            !lexical_only
                && g.config_hash == rec.config_hash
                && g.indexes.contains_key(crate::precise::INDEX)
                && rec.indexes.iter().all(|(k, v)| g.indexes.get(k) == Some(v))
        })
        .unwrap_or(rec);
    // Everything the generation refers to is durable before the generation is (BP-12: one batched
    // flush instead of a sync per segment).
    store.flush()?;
    let published = publish(&rec, current.as_ref().map(|s| s.version));
    // Another process may have published this same generation meanwhile (BP-12: the daemon's indexer
    // and `cerag index` both index HEAD).
    let (state, adopted) =
        crate::store::adopt_if_same(catalog, published, &opts.repo_name, &opts.ref_name, &rec.id)?;
    catalog.observe(&opts.repo_name, &opts.ref_name, &commit)?;
    let moved = !adopted
        && current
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
        graph: graph_report,
    })
}

/// The classes of a file record.
pub fn classes(rec: &FileRecord) -> ClassSet {
    ClassSet(rec.class_flags)
}
