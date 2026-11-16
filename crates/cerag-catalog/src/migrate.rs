//! Rollback by version and side-by-side migrations (BP-25: INC-061, INC-070 to INC-072, NFR-064).
//!
//! **Rollback.** A [`Selector`] names a faulty extractor set, model version or configuration. Every ref
//! in scope (some repositories, or all of a tenant's) whose current generation it matches moves back to
//! the newest earlier generation in its history that it does not match. The plan can be listed first
//! (`dry_run`); applying it is one compare-and-swap pointer move per ref.
//!
//! **Migrations.** A new extractor, chunker or model builds new generations beside the old ones, at
//! candidate refs (`<ref>@candidate/<id>`), throttled and at backfill pace, after a cost estimate.
//! Shadow reads compare old and candidate on stored queries. The switch moves each ref to its
//! candidate (a pointer move) and pins the old generation, so rollback stays one move away. Each
//! generation is built by one ingest with one extractor set, so its layers never mix versions
//! (INC-071).

use crate::store::CatalogStore;
use crate::{CatalogError, GenerationRecord, IngestOptions};
use cerag_cas::SegmentStore;
use serde::{Deserialize, Serialize};
use std::time::Duration;

type Result<T> = std::result::Result<T, CatalogError>;

/// What a rollback looks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Selector {
    /// Generations built by this extractor set.
    Extractor(String),
    /// Generations using this model version for a model-derived layer (`name`, `version`).
    Model(String, String),
    /// Generations built with this configuration hash.
    Config(String),
}

impl Selector {
    /// Whether a generation is affected.
    pub fn matches(&self, g: &GenerationRecord) -> bool {
        match self {
            Selector::Extractor(e) => &g.extractor_set == e,
            Selector::Model(name, v) => g.model_versions.get(name) == Some(v),
            Selector::Config(c) => &g.config_hash == c,
        }
    }
}

/// One pointer move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Move {
    /// Repository.
    pub repo: String,
    /// Ref.
    pub ref_name: String,
    /// Generation before.
    pub from: String,
    /// Generation after.
    pub to: String,
}

/// A rollback's plan or result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rollback {
    /// Moves made (or, in a dry run, to be made).
    pub moves: Vec<Move>,
    /// Affected refs with no earlier unaffected generation: left in place, for a rebuild.
    pub stuck: Vec<(String, String)>,
    /// Refs whose move lost a race with a concurrent publish; run again.
    pub conflicts: Vec<(String, String)>,
    /// Only planned.
    pub dry_run: bool,
}

/// Plans, and unless `dry_run` applies, a rollback over `repos` (every repository when empty).
pub fn rollback(
    store: &dyn CatalogStore,
    repos: &[String],
    sel: &Selector,
    dry_run: bool,
) -> Result<Rollback> {
    let all = store.repos()?;
    let mut out = Rollback {
        moves: Vec::new(),
        stuck: Vec::new(),
        conflicts: Vec::new(),
        dry_run,
    };
    for repo in all.iter().filter(|r| repos.is_empty() || repos.contains(r)) {
        for (name, state) in store.refs(repo)? {
            let Some(cur) = store.generation(&state.generation)? else {
                continue;
            };
            if !sel.matches(&cur) {
                continue;
            }
            let mut target = None;
            for m in store.history(repo, &name)?.iter().rev() {
                if let Some(g) = store.generation(&m.to)?
                    && !sel.matches(&g)
                {
                    target = Some(g.id);
                    break;
                }
            }
            let Some(to) = target else {
                out.stuck.push((repo.clone(), name));
                continue;
            };
            let mv = Move {
                repo: repo.clone(),
                ref_name: name.clone(),
                from: cur.id.clone(),
                to: to.clone(),
            };
            if !dry_run {
                match store.move_ref(repo, &name, &to, Some(state.version), "rollback") {
                    Ok(_) => {}
                    Err(CatalogError::Conflict { .. }) => {
                        out.conflicts.push((repo.clone(), name));
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            out.moves.push(mv);
        }
    }
    Ok(out)
}

/// The candidate ref of `ref_name` in migration `id`.
pub fn candidate_ref(ref_name: &str, id: &str) -> String {
    format!("{ref_name}@candidate/{id}")
}

fn is_candidate(ref_name: &str) -> bool {
    ref_name.contains("@candidate/")
}

/// A migration: which repositories, and the configuration the new generations are built with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Migration {
    /// Identifier, used in candidate refs.
    pub id: String,
    /// Repositories (all when empty).
    pub repos: Vec<String>,
    /// The configuration hash of the new generations (the new extractors' build sets their own
    /// extractor set).
    pub config_hash: String,
    /// Throughput assumed for the estimate, files per second.
    pub files_per_sec: f64,
}

/// What a migration will cost (INC-072).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    /// Refs to rebuild.
    pub refs: usize,
    /// Files in their current generations.
    pub files: u64,
    /// Bytes.
    pub bytes: u64,
    /// Seconds at the assumed throughput, before cached segments are reused.
    pub seconds: f64,
}

fn targets(store: &dyn CatalogStore, m: &Migration) -> Result<Vec<(String, String, GenerationRecord)>> {
    let mut out = Vec::new();
    for repo in store.repos()? {
        if !m.repos.is_empty() && !m.repos.contains(&repo) {
            continue;
        }
        for (name, st) in store.refs(&repo)? {
            if is_candidate(&name) {
                continue;
            }
            if let Some(g) = store.generation(&st.generation)? {
                out.push((repo.clone(), name, g));
            }
        }
    }
    Ok(out)
}

/// The cost of a migration, from the current generations' counts.
pub fn estimate(store: &dyn CatalogStore, m: &Migration) -> Result<Estimate> {
    let t = targets(store, m)?;
    let files: u64 = t.iter().map(|(_, _, g)| g.stats.files).sum();
    Ok(Estimate {
        refs: t.len(),
        files,
        bytes: t.iter().map(|(_, _, g)| g.stats.bytes).sum(),
        seconds: files as f64 / m.files_per_sec.max(0.001),
    })
}

/// What a build step did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Built {
    /// Candidates built: (repository, ref, generation).
    pub built: Vec<(String, String, String)>,
    /// Refs already having a current candidate.
    pub done: usize,
    /// Refs left for the next step (the budget ran out).
    pub remaining: usize,
    /// Refs that could not be built, with why.
    pub failed: Vec<(String, String, String)>,
}

/// Builds candidates for at most `budget` refs, waiting `pause` between them (throttling at
/// backfill pace). `git` opens a repository's Git data (the pipeline's mirror). Run it again until
/// nothing remains; refs whose candidate already sits at the ref's commit are skipped.
pub fn build<S: SegmentStore>(
    store: &S,
    catalog: &dyn CatalogStore,
    m: &Migration,
    git: &dyn Fn(&str) -> Option<cerag_git::Repo>,
    isolation: &cerag_parse::Isolation,
    budget: usize,
    pause: Duration,
) -> Result<Built> {
    let mut out = Built::default();
    for (repo, name, cur) in targets(catalog, m)? {
        let cand = candidate_ref(&name, &m.id);
        let existing = match catalog.resolve(&repo, &cand)? {
            Some(s) => catalog.generation(&s.generation)?,
            None => None,
        };
        if existing.as_ref().is_some_and(|g| g.commit == cur.commit) {
            out.done += 1;
            continue;
        }
        if out.built.len() + out.failed.len() >= budget {
            out.remaining += 1;
            continue;
        }
        let Some(g) = git(&repo) else {
            out.failed
                .push((repo, name, "no Git data for the repository".into()));
            continue;
        };
        let opts = IngestOptions {
            repo_name: repo.clone(),
            rev: cur.commit.clone(),
            ref_name: cand.clone(),
            config_hash: m.config_hash.clone(),
            isolation: isolation.clone(),
        };
        match crate::ingest_into(&g, store, catalog, &opts) {
            Ok(r) => out.built.push((repo, name, r.generation.id)),
            Err(e) => out.failed.push((repo, name, e.to_string())),
        }
        if !pause.is_zero() {
            std::thread::sleep(pause);
        }
    }
    Ok(out)
}

/// Each migrated ref with its current and candidate generations.
pub fn pairs(
    catalog: &dyn CatalogStore,
    m: &Migration,
) -> Result<Vec<(String, String, GenerationRecord, GenerationRecord)>> {
    let mut out = Vec::new();
    for (repo, name, cur) in targets(catalog, m)? {
        if let Some(s) = catalog.resolve(&repo, &candidate_ref(&name, &m.id))?
            && let Some(cand) = catalog.generation(&s.generation)?
        {
            out.push((repo, name, cur, cand));
        }
    }
    Ok(out)
}

/// A switch's result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Switch {
    /// Refs moved to their candidates.
    pub moves: Vec<Move>,
    /// Refs whose head moved after their candidate was built: rebuild first.
    pub stale: Vec<(String, String)>,
}

/// Switches every ref to its candidate: one pointer move each; the old generation is pinned for
/// rollback and the candidate ref removed.
pub fn switch(catalog: &dyn CatalogStore, m: &Migration) -> Result<Switch> {
    let mut out = Switch::default();
    for (repo, name, cur, cand) in pairs(catalog, m)? {
        if cand.commit != cur.commit {
            out.stale.push((repo, name));
            continue;
        }
        let Some(state) = catalog.resolve(&repo, &name)? else {
            continue;
        };
        catalog.pin(&cur.id, &format!("migration {} rollback", m.id))?;
        match catalog.move_ref(
            &repo,
            &name,
            &cand.id,
            Some(state.version),
            &format!("migration {}", m.id),
        ) {
            Ok(_) => {}
            Err(CatalogError::Conflict { .. }) => {
                out.stale.push((repo, name));
                continue;
            }
            Err(e) => return Err(e),
        }
        catalog.delete_ref(&repo, &candidate_ref(&name, &m.id))?;
        out.moves.push(Move {
            repo,
            ref_name: name,
            from: cur.id,
            to: cand.id,
        });
    }
    Ok(out)
}

/// Abandons a migration: removes its candidate refs. Their generations become collectable.
pub fn abort(catalog: &dyn CatalogStore, m: &Migration) -> Result<usize> {
    let mut n = 0;
    for (repo, name, _, _) in pairs(catalog, m)? {
        if catalog.delete_ref(&repo, &candidate_ref(&name, &m.id))? {
            n += 1;
        }
    }
    Ok(n)
}
