//! Audience indexes for path-level permissions (SEC-025, BP-55).
//!
//! A repository with path rules is indexed once whole (`HEAD`, for readers allowed every rule) and once
//! per audience (`audience/<key>`, each built from the paths that audience may read). Callers are served
//! from their audience's index, so filtering costs nothing at query time: the price is paid at indexing,
//! once per distinct audience. Unchanged files' scans, facts and segments are shared between them
//! (content-addressed), so each extra audience costs its manifest, lexical shards and link table.
//!
//! Audience indexes follow `HEAD`: they are rebuilt whenever `HEAD` is indexed and whenever the rules or
//! the readers change. A caller whose audience has no index yet is refused, never served the whole
//! repository (the engine fails closed).

use cerag_authz::{AuthzStore, PathRules};
use cerag_cas::SegmentStore;
use cerag_catalog::store::CatalogStore;
use cerag_catalog::{IngestOptions, ingest_audience};
use std::collections::BTreeSet;
use std::sync::Arc;

/// One audience index built.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudienceIndex {
    /// The audience key (its ref is `audience/<key>`).
    pub key: String,
    /// The generation now at the ref.
    pub generation: String,
    /// Files in it.
    pub files: u64,
}

/// What a build did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AudienceReport {
    /// Indexes built or confirmed current.
    pub built: Vec<AudienceIndex>,
    /// Audience refs removed: their rules or readers no longer exist.
    pub removed: Vec<String>,
    /// Files in the whole repository's generation, for comparison.
    pub whole_files: u64,
}

/// The repository's rules, if it has any.
pub fn rules_of(authz: &dyn AuthzStore, repo: &str) -> Result<Option<PathRules>, String> {
    Ok(authz
        .path_rules()
        .map_err(|e| e.0)?
        .into_iter()
        .find(|r| r.repo == repo))
}

/// Builds every audience index of `repo` at `commit` and removes audience refs no caller can have any
/// more. Without rules, it only removes leftovers.
pub fn build<S: SegmentStore>(
    mirror: &cerag_git::Repo,
    store: &S,
    catalog: &dyn CatalogStore,
    authz: &dyn AuthzStore,
    repo: &str,
    commit: &str,
    isolation: cerag_parse::Isolation,
) -> Result<AudienceReport, String> {
    let mut report = AudienceReport {
        whole_files: catalog
            .resolve(repo, "HEAD")
            .map_err(|e| e.to_string())?
            .and_then(|s| catalog.generation(&s.generation).ok().flatten())
            .map_or(0, |g| g.stats.files),
        ..Default::default()
    };
    let audiences = match rules_of(authz, repo)? {
        Some(rules) => {
            let readers: BTreeSet<String> = authz
                .access(repo)
                .map_err(|e| e.0)?
                .map(|a| a.readers)
                .unwrap_or_default();
            Arc::new(rules).audiences(readers.iter().map(String::as_str))
        }
        None => Vec::new(),
    };
    let wanted: BTreeSet<String> = audiences.iter().map(|a| a.ref_name()).collect();
    for a in &audiences {
        let opts = IngestOptions {
            repo_name: repo.to_string(),
            rev: commit.to_string(),
            ref_name: a.ref_name(),
            // The audience is part of the generation's identity, beside its manifest.
            config_hash: format!("audience:{}", a.key),
            isolation: isolation.clone(),
        };
        let r =
            ingest_audience(mirror, store, catalog, &opts, &|p| a.allows(p)).map_err(|e| e.to_string())?;
        report.built.push(AudienceIndex {
            key: a.key.clone(),
            generation: r.generation.id.clone(),
            files: r.generation.stats.files,
        });
    }
    for (name, _) in catalog.refs(repo).map_err(|e| e.to_string())? {
        if name.starts_with("audience/") && !wanted.contains(&name) {
            catalog.delete_ref(repo, &name).map_err(|e| e.to_string())?;
            report.removed.push(name);
        }
    }
    Ok(report)
}
