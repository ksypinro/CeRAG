//! Working-tree overlays (BP-10: ING-060 to ING-064, INC-091).
//!
//! An overlay generation describes the working tree as a base generation plus the paths that differ:
//!
//! 1. The base is the generation for `HEAD`, or for the nearest ancestor that has one (ING-063); the
//!    report says which.
//! 2. Changes relative to the base commit come from Git: modified, added, deleted, and untracked files
//!    that are not ignored. Changed files are hashed into the object database without filters, so their
//!    segments are keyed by blob exactly as committed files are (ING-062).
//! 3. Only changed files are classified, scanned, parsed and given lexical documents; everything else
//!    is shared with the base. The manifest is patched along changed paths only.
//! 4. The lexical mutation layer is a small shard of the changed files plus tombstones hiding their base
//!    versions; search reads the base shards and the overlay shard together (INC-091).
//!
//! Overlays are published under `worktree/<workspace>`, are private to the machine and are never sent
//! anywhere (ING-064).

use crate::catalog::Catalog;
use crate::generation::{GenerationKind, GenerationRecord, NewGeneration};
use crate::ingest::{lexical_docs, process_entries, repo_inputs};
use crate::manifest::{self, FileRecord};
use crate::{IndexError, Result};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_git::Repo;
use cerag_git::worktree::{self, ChangeKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// Domain for overlay index keys.
pub const OVERLAY_DOMAIN: &str = "cerag overlay index v1";

/// How many ancestors to search for a base generation.
const ANCESTOR_SEARCH: usize = 500;

/// The catalogue ref holding a workspace's overlay.
pub fn overlay_ref(workspace: &str) -> String {
    format!("worktree/{workspace}")
}

/// The lexical mutation layer: the changed files' shard and the base versions it hides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayIndex {
    /// Shard of changed and added files.
    pub shard: cerag_lexical::Shard,
    /// Base documents hidden by the overlay, as `path\0blob`.
    pub hidden: Vec<String>,
    /// Changed or added paths.
    pub changed: Vec<String>,
    /// Deleted paths.
    pub deleted: Vec<String>,
    /// The shard covers the whole working tree and replaces the base shards (a control file changed, so
    /// every file was reclassified).
    pub replaces_base: bool,
}

/// Overlay settings.
#[derive(Debug, Clone)]
pub struct OverlayOptions {
    /// Repository name in the catalogue.
    pub repo_name: String,
    /// Workspace name (`[A-Za-z0-9_-]`).
    pub workspace: String,
    /// Where parsing runs.
    pub isolation: cerag_parse::Isolation,
}

/// What an overlay update did.
#[derive(Debug, Clone)]
pub struct OverlayReport {
    /// The overlay generation now at `worktree/<workspace>`.
    pub generation: GenerationRecord,
    /// Its base.
    pub base: GenerationRecord,
    /// The commit `HEAD` points at.
    pub head: Option<String>,
    /// Whether the base is `HEAD` itself (otherwise an ancestor plus a computed diff).
    pub exact_base: bool,
    /// Changed or added paths.
    pub changed: usize,
    /// Deleted paths.
    pub deleted: usize,
    /// Blobs scanned for the first time.
    pub scanned: u64,
    /// Wall-clock time.
    pub elapsed: Duration,
    /// Problems that did not stop the update.
    pub warnings: Vec<String>,
}

fn is_control(path: &str) -> bool {
    path == ".cerag.yaml"
        || path == ".ceragignore"
        || path == ".gitattributes"
        || path.ends_with("/.gitattributes")
}

/// Finds the base generation: `HEAD`'s, or the nearest ancestor's.
fn find_base(
    repo: &Repo,
    catalog: &Catalog,
    repo_name: &str,
    head: &str,
) -> Result<(GenerationRecord, bool)> {
    for (i, c) in repo.ancestors(head, ANCESTOR_SEARCH)?.iter().enumerate() {
        if let Some(g) = catalog.base_for_commit(repo_name, c)? {
            return Ok((g, i == 0));
        }
    }
    Err(IndexError::Corrupt(format!(
        "{repo_name} has no indexed generation for HEAD or its last {ANCESTOR_SEARCH} ancestors; run `cerag index` first"
    )))
}

/// Recomputes the working-tree overlay and publishes it.
pub fn update_overlay<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &Catalog,
    opts: &OverlayOptions,
) -> Result<OverlayReport> {
    let start = Instant::now();
    let span = cerag_telemetry::spans::internal("index", "overlay");
    let _enter = span.enter();
    let head = worktree::head(repo);
    let Some(head_commit) = head.clone() else {
        return Err(IndexError::Corrupt("the repository has no commits yet".into()));
    };
    let (base, exact_base) = find_base(repo, catalog, &opts.repo_name, &head_commit)?;
    let changes = worktree::changes(repo, &base.commit)?;
    build_overlay(
        repo,
        store,
        catalog,
        Target {
            repo_name: &opts.repo_name,
            ref_name: &overlay_ref(&opts.workspace),
            isolation: &opts.isolation,
        },
        base,
        exact_base,
        head,
        head_commit,
        changes,
        start,
    )
}

/// The catalogue ref of a pull request's overlay (INC-021).
pub fn pull_request_ref(number: u64) -> String {
    format!("pull/{number}")
}

/// Settings for an overlay between two commits.
#[derive(Debug, Clone)]
pub struct CommitOverlayOptions {
    /// Repository name in the catalogue.
    pub repo_name: String,
    /// The ref to publish under (`pull/7`).
    pub ref_name: String,
    /// The commit whose base generation the overlay sits on (a pull request's merge base).
    pub base_commit: String,
    /// The commit the overlay describes (the pull request's head).
    pub head_commit: String,
    /// Where parsing runs.
    pub isolation: cerag_parse::Isolation,
}

/// The paths that differ between two commits, as working-tree changes of `head` against `base`.
pub fn commit_changes(repo: &Repo, base: &str, head: &str) -> Result<Vec<worktree::WorkChange>> {
    let old: BTreeMap<String, cerag_git::TreeEntry> = repo
        .ls_tree(base)?
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
    let new: BTreeMap<String, cerag_git::TreeEntry> = repo
        .ls_tree(head)?
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
    let mut out = Vec::new();
    for (path, e) in &new {
        match old.get(path) {
            Some(o) if o.oid == e.oid && o.kind == e.kind => {}
            Some(_) => out.push(worktree::WorkChange {
                path: path.clone(),
                kind: ChangeKind::Modified,
                entry: Some(e.clone()),
            }),
            None => out.push(worktree::WorkChange {
                path: path.clone(),
                kind: ChangeKind::Added,
                entry: Some(e.clone()),
            }),
        }
    }
    for path in old.keys().filter(|p| !new.contains_key(*p)) {
        out.push(worktree::WorkChange {
            path: path.clone(),
            kind: ChangeKind::Deleted,
            entry: None,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The base generation built for exactly `commit`, in any catalogue backend.
pub fn base_generation(
    catalog: &dyn crate::CatalogStore,
    repo_name: &str,
    commit: &str,
) -> Result<Option<GenerationRecord>> {
    Ok(catalog
        .generations(repo_name)?
        .into_iter()
        .find(|g| g.commit == commit && g.kind == GenerationKind::Base))
}

/// Builds and publishes an overlay of `head_commit` over the base generation of `base_commit`
/// (pull-request overlays, INC-021): only the paths that differ are processed; everything else is
/// shared with the base. The base generation must exist.
pub fn commit_overlay<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::CatalogStore,
    opts: &CommitOverlayOptions,
) -> Result<OverlayReport> {
    let start = Instant::now();
    let span = cerag_telemetry::spans::internal("index", "pull_request_overlay");
    let _enter = span.enter();
    let base = base_generation(catalog, &opts.repo_name, &opts.base_commit)?.ok_or_else(|| {
        IndexError::Corrupt(format!(
            "{} has no base generation for {}",
            opts.repo_name, opts.base_commit
        ))
    })?;
    let changes = commit_changes(repo, &opts.base_commit, &opts.head_commit)?;
    build_overlay(
        repo,
        store,
        catalog,
        Target {
            repo_name: &opts.repo_name,
            ref_name: &opts.ref_name,
            isolation: &opts.isolation,
        },
        base,
        true,
        Some(opts.head_commit.clone()),
        opts.head_commit.clone(),
        changes,
        start,
    )
}

/// Where an overlay is published.
struct Target<'a> {
    repo_name: &'a str,
    ref_name: &'a str,
    isolation: &'a cerag_parse::Isolation,
}

#[allow(clippy::too_many_arguments)]
fn build_overlay<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn crate::CatalogStore,
    target: Target<'_>,
    base: GenerationRecord,
    exact_base: bool,
    head: Option<String>,
    head_commit: String,
    changes: Vec<worktree::WorkChange>,
    start: Instant,
) -> Result<OverlayReport> {
    let base_root = base
        .root()
        .ok_or_else(|| IndexError::Corrupt("base generation has a malformed root".into()))?;

    // Classification inputs: the base's, unless a control file changed, in which case every file is
    // reclassified against the working tree's control files.
    let control_changed = changes.iter().any(|c| is_control(&c.path));
    let mut warnings = Vec::new();
    let mut base_entries = repo.ls_tree(&base.commit)?;
    let entries_for_inputs = if control_changed {
        let mut by_path: BTreeMap<String, cerag_git::TreeEntry> =
            base_entries.drain(..).map(|e| (e.path.clone(), e)).collect();
        for c in &changes {
            match &c.entry {
                Some(e) => {
                    by_path.insert(c.path.clone(), e.clone());
                }
                None => {
                    by_path.remove(&c.path);
                }
            }
        }
        by_path.into_values().collect::<Vec<_>>()
    } else {
        base_entries
    };
    let (inputs, _) = repo_inputs(repo, &entries_for_inputs, &mut warnings);
    let to_process: Vec<cerag_git::TreeEntry> = if control_changed {
        entries_for_inputs
    } else {
        changes.iter().filter_map(|c| c.entry.clone()).collect()
    };
    let processed = process_entries(repo, store, to_process, &inputs, target.isolation, warnings)?;
    let mut files = processed.files;
    let lexical_inputs = lexical_docs(repo, store, &mut files, processed.hard_cap)?;

    // Manifest: the base patched along changed paths.
    let mut patch: BTreeMap<String, Option<FileRecord>> = BTreeMap::new();
    let changed_set: std::collections::BTreeSet<&str> = changes
        .iter()
        .filter(|c| c.entry.is_some())
        .map(|c| c.path.as_str())
        .collect();
    let deleted: Vec<String> = changes
        .iter()
        .filter(|c| c.kind == ChangeKind::Deleted)
        .map(|c| c.path.clone())
        .collect();
    for (path, rec) in &files {
        if control_changed || changed_set.contains(path.as_str()) {
            patch.insert(path.clone(), Some(rec.clone()));
        }
    }
    for d in &deleted {
        patch.insert(d.clone(), None);
    }
    let root = if control_changed {
        manifest::build(store, files.clone())?
    } else {
        manifest::apply(store, &base_root, &patch)?
    };

    // Mutation layer: changed files in a small shard; their base versions hidden.
    let mut builder = cerag_lexical::ShardBuilder::default();
    let mut hidden = Vec::new();
    let changed: Vec<String> = patch
        .iter()
        .filter(|(_, v)| v.is_some())
        .map(|(k, _)| k.clone())
        .collect();
    for (meta, key) in lexical_inputs {
        if !(control_changed || changed_set.contains(meta.path.as_str())) {
            continue;
        }
        let doc = match key {
            Some(k) => store.get::<cerag_lexical::LexDoc>(&k)?.ok_or_else(|| {
                IndexError::Corrupt(format!("lexical document for {} is missing", meta.path))
            })?,
            None => cerag_lexical::lex_doc("", None),
        };
        builder.add(meta, doc);
    }
    for path in patch.keys() {
        if let Some(old) = manifest::lookup(store, &base_root, path)? {
            let new_blob = patch[path].as_ref().map(|r| r.blob_oid.as_str());
            if new_blob != Some(old.blob_oid.as_str()) {
                hidden.push(format!("{path}\0{}", old.blob_oid));
            }
        }
    }
    let overlay = OverlayIndex {
        shard: builder.build(),
        hidden,
        changed: changed.clone(),
        deleted: deleted.clone(),
        replaces_base: control_changed,
    };
    let overlay_key = SegmentKey::of_content(OVERLAY_DOMAIN, &cerag_cas::payload(&overlay)?);
    if !store.contains(&overlay_key)? {
        store.put(&overlay_key, &overlay)?;
    }

    // Counts describe the working-tree change set, also when a control-file change reclassified everything.
    let n_changed = changes.iter().filter(|c| c.entry.is_some()).count();
    let mut stats = processed.stats;
    stats.files = n_changed as u64;
    let current = catalog.resolve(target.repo_name, target.ref_name)?;
    let mut indexes = BTreeMap::new();
    indexes.insert(
        "lexical".to_string(),
        base.indexes.get("lexical").cloned().unwrap_or_default(),
    );
    indexes.insert("overlay".to_string(), vec![overlay_key.to_hex()]);
    // The working tree's graph: the link step over the overlay manifest. Only changed files and their
    // dependents are re-resolved; the rest comes from the link cache (BP-14).
    let graph = crate::graph::build_for_root(repo, store, &root)?;
    indexes.extend(crate::graph::indexes(&graph));
    let rec = GenerationRecord::new(NewGeneration {
        repo: target.repo_name.to_string(),
        commit: head_commit,
        parent: current.as_ref().map(|s| s.generation.clone()),
        kind: GenerationKind::Overlay,
        root_manifest: root,
        layers: {
            let mut l = base.layers.clone();
            l.insert("graph".into(), crate::generation::LayerState::Ready);
            l
        },
        extractor_set: base.extractor_set.clone(),
        config_hash: base.config_hash.clone(),
        model_versions: base.model_versions.clone(),
        stats,
        created_at_unix: crate::catalog::now(),
    })
    .with_indexes(indexes)
    .with_base(base.id.clone());
    store.flush()?;
    let published = catalog.publish(&rec, target.ref_name, current.as_ref().map(|s| s.version));
    let (state, _) =
        crate::store::adopt_if_same(catalog, published, target.repo_name, target.ref_name, &rec.id)?;
    let generation = catalog
        .generation(&state.generation)?
        .ok_or_else(|| IndexError::Corrupt("published overlay vanished".into()))?;
    Ok(OverlayReport {
        generation,
        base,
        head,
        exact_base,
        changed: n_changed,
        deleted: deleted.len(),
        scanned: processed.scanned,
        elapsed: start.elapsed(),
        warnings: processed.warnings,
    })
}
