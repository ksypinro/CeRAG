//! Merge-queue overlays (INC-094, BP-56): what a base branch will hold once the queue merges.
//!
//! A merge queue (GitHub's names its branches `gh-readonly-queue/<base>/pr-<N>-<head sha>`) tests each
//! entry on a commit that holds the base, every entry ahead of it and the entry itself. CeRAG builds
//! one overlay per entry over the base tip's generation and publishes it as `queue/<base>/pr-<N>`;
//! `queue/<base>` names the last entry: the base as it will be when the whole queue lands. Entries
//! that left the queue lose their refs. Tools read them like any ref (`ref: "queue/main/pr-7"`).

use crate::overlay::{CommitOverlayOptions, OverlayReport, base_generation, commit_overlay};
use crate::{CatalogStore, IngestOptions, Result, ingest_into};
use cerag_cas::SegmentStore;
use cerag_git::Repo;
use serde::Serialize;
use std::collections::BTreeSet;

/// Entries considered at most; a longer queue keeps its first entries.
pub const MAX_ENTRIES: usize = 32;

/// Settings for a queue update.
#[derive(Debug, Clone)]
pub struct QueueOptions {
    /// Repository name in the catalogue.
    pub repo_name: String,
    /// The base branch the queue merges into (`main`).
    pub base: String,
    /// Where queue branches are read: `refs/heads` (a mirror of the host) or `refs/remotes/<remote>`.
    pub namespace: String,
    /// Where parsing runs.
    pub isolation: cerag_parse::Isolation,
}

/// One queue entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Pull request number.
    pub number: u64,
    /// The pull request's head, as the branch name gives it (often abbreviated).
    pub pr_head: String,
    /// The merge-group commit the queue tests.
    pub commit: String,
    /// The git ref it was read from.
    pub git_ref: String,
}

/// What a queue update did.
#[derive(Debug, Clone, Serialize)]
pub struct QueueReport {
    /// The base tip every overlay sits on.
    pub base_commit: String,
    /// Entries in queue order, each with its catalogue ref and the paths it changes against the base.
    pub entries: Vec<Published>,
    /// Catalogue refs removed because their entry left the queue.
    pub removed: Vec<String>,
    /// Problems that did not stop the update.
    pub warnings: Vec<String>,
}

/// One published entry.
#[derive(Debug, Clone, Serialize)]
pub struct Published {
    /// The entry.
    #[serde(flatten)]
    pub entry: Entry,
    /// Catalogue ref.
    pub ref_name: String,
    /// Generation id.
    pub generation: String,
    /// Paths changed or added against the base.
    pub changed: usize,
    /// Paths deleted against the base.
    pub deleted: usize,
}

/// The catalogue ref of a queue (`queue/main`) or of one of its entries (`queue/main/pr-7`).
pub fn queue_ref(base: &str, number: Option<u64>) -> String {
    match number {
        Some(n) => format!("queue/{base}/pr-{n}"),
        None => format!("queue/{base}"),
    }
}

/// Parses `…/gh-readonly-queue/<base>/pr-<N>-<sha>` for the given base.
pub fn parse_entry(git_ref: &str, base: &str) -> Option<(u64, String)> {
    let (_, rest) = git_ref.split_once("gh-readonly-queue/")?;
    let tail = rest.strip_prefix(base)?.strip_prefix("/pr-")?;
    let (n, sha) = tail.split_once('-')?;
    let hex = !sha.is_empty() && sha.len() <= 64 && sha.chars().all(|c| c.is_ascii_hexdigit());
    if !hex {
        return None;
    }
    Some((n.parse().ok()?, sha.to_string()))
}

/// The queue's entries, in queue order: an entry's commit holds every entry ahead of it, so the
/// order is by how many other entries are its ancestors. Entries whose commits do not form one line
/// (a queue being rebuilt) are dropped with a warning.
pub fn entries(repo: &Repo, opts: &QueueOptions, warnings: &mut Vec<String>) -> Result<Vec<Entry>> {
    let prefix = format!(
        "{}/gh-readonly-queue/{}",
        opts.namespace.trim_end_matches('/'),
        opts.base
    );
    let mut found: Vec<Entry> = repo
        .refs_under(&[prefix.as_str()])?
        .into_iter()
        .filter_map(|(r, commit)| {
            let (number, pr_head) = parse_entry(&r, &opts.base)?;
            Some(Entry {
                number,
                pr_head,
                commit,
                git_ref: r,
            })
        })
        .collect();
    if found.len() > MAX_ENTRIES {
        warnings.push(format!(
            "the queue has {} entries; the first {MAX_ENTRIES} are indexed",
            found.len()
        ));
    }
    let is_ancestor = |a: &str, b: &str| repo.merge_base(a, b).map(|m| m == a).unwrap_or(false);
    let mut ranked: Vec<(usize, Entry)> = found
        .iter()
        .map(|e| {
            let n = found
                .iter()
                .filter(|o| o.commit != e.commit && is_ancestor(&o.commit, &e.commit))
                .count();
            (n, e.clone())
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.number.cmp(&b.1.number)));
    found = ranked.into_iter().map(|(_, e)| e).collect();
    // One entry per pull request: a re-queued one keeps its later branch in commit order.
    let mut line: Vec<Entry> = Vec::new();
    for e in found {
        if line.iter().any(|o| o.number == e.number) {
            warnings.push(format!(
                "pull request {} is queued twice; the later entry is kept",
                e.number
            ));
            line.retain(|o| o.number != e.number);
        }
        match line.last() {
            Some(prev) if !is_ancestor(&prev.commit, &e.commit) => warnings.push(format!(
                "{} does not build on the entry ahead of it; left out until the queue settles",
                e.git_ref
            )),
            _ => line.push(e),
        }
    }
    line.truncate(MAX_ENTRIES);
    Ok(line)
}

/// Builds or refreshes the overlays of the queue into `opts.base` and removes those of entries that
/// left it. The base tip's generation is built first when the catalogue has none.
pub fn update_queue<S: SegmentStore>(
    repo: &Repo,
    store: &S,
    catalog: &dyn CatalogStore,
    opts: &QueueOptions,
) -> Result<QueueReport> {
    let mut warnings = Vec::new();
    let queue = entries(repo, opts, &mut warnings)?;
    let base_ref = format!("{}/{}", opts.namespace.trim_end_matches('/'), opts.base);
    let tip = repo.resolve(&base_ref)?;
    // The overlays sit on what the first entry was built on: normally the tip, earlier if the base
    // moved after the queue formed.
    let base_commit = match queue.first() {
        Some(e) => repo.merge_base(&e.commit, &tip)?,
        None => tip,
    };
    let mut keep: BTreeSet<String> = BTreeSet::new();
    let mut published = Vec::new();
    if !queue.is_empty() {
        let base_name = format!("{}/base", queue_ref(&opts.base, None));
        if base_generation(catalog, &opts.repo_name, &base_commit)?.is_none() {
            ingest_into(
                repo,
                store,
                catalog,
                &IngestOptions {
                    repo_name: opts.repo_name.clone(),
                    rev: base_commit.clone(),
                    ref_name: base_name.clone(),
                    config_hash: "queue".into(),
                    isolation: opts.isolation.clone(),
                },
            )?;
            keep.insert(base_name);
        }
        let mut last: Option<OverlayReport> = None;
        for e in &queue {
            let ref_name = queue_ref(&opts.base, Some(e.number));
            let current = catalog
                .resolve(&opts.repo_name, &ref_name)?
                .and_then(|s| catalog.generation(&s.generation).ok().flatten());
            let report = match current {
                Some(g) if g.commit == e.commit => None,
                _ => Some(commit_overlay(
                    repo,
                    store,
                    catalog,
                    &CommitOverlayOptions {
                        repo_name: opts.repo_name.clone(),
                        ref_name: ref_name.clone(),
                        base_commit: base_commit.clone(),
                        head_commit: e.commit.clone(),
                        isolation: opts.isolation.clone(),
                    },
                )?),
            };
            let state = catalog
                .resolve(&opts.repo_name, &ref_name)?
                .ok_or_else(|| crate::IndexError::Corrupt(format!("{ref_name} was not published")))?;
            published.push(Published {
                entry: e.clone(),
                ref_name: ref_name.clone(),
                generation: state.generation.clone(),
                changed: report.as_ref().map(|r| r.changed).unwrap_or(0),
                deleted: report.as_ref().map(|r| r.deleted).unwrap_or(0),
            });
            if let Some(r) = report {
                warnings.extend(r.warnings.iter().cloned());
                last = Some(r);
            }
            keep.insert(ref_name);
        }
        // `queue/<base>`: the tail entry's generation.
        let tail = published.last().map(|p| p.generation.clone()).unwrap_or_default();
        let rec = match last.filter(|r| r.generation.id == tail) {
            Some(r) => Some(r.generation),
            None => catalog.generation(&tail)?,
        };
        let name = queue_ref(&opts.base, None);
        let at = catalog.resolve(&opts.repo_name, &name)?;
        if let Some(rec) = rec
            && at.as_ref().map(|s| s.generation.as_str()) != Some(rec.id.as_str())
        {
            catalog.publish(&rec, &name, at.map(|s| s.version))?;
        }
        keep.insert(name);
    }
    // Entries that left the queue; the base ref stays while any overlay may still use it.
    let prefix = format!("{}/", queue_ref(&opts.base, None));
    let whole = queue_ref(&opts.base, None);
    let base_name = format!("{whole}/base");
    let mut removed = Vec::new();
    for (r, _) in catalog.refs(&opts.repo_name)? {
        let ours = r == whole || r.starts_with(&prefix);
        let stays = keep.contains(&r) || (r == base_name && !queue.is_empty());
        if ours && !stays && catalog.delete_ref(&opts.repo_name, &r)? {
            removed.push(r);
        }
    }
    Ok(QueueReport {
        base_commit,
        entries: published,
        removed,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_branch_names_parse_for_their_base_only() {
        assert_eq!(
            parse_entry("refs/heads/gh-readonly-queue/main/pr-42-0123abcd", "main"),
            Some((42, "0123abcd".into()))
        );
        assert_eq!(
            parse_entry(
                "refs/remotes/origin/gh-readonly-queue/release/v2/pr-7-ffee",
                "release/v2"
            ),
            Some((7, "ffee".into()))
        );
        assert_eq!(
            parse_entry("refs/heads/gh-readonly-queue/main/pr-42-0123abcd", "mai"),
            None
        );
        assert_eq!(
            parse_entry("refs/heads/gh-readonly-queue/main/pr-x-0123", "main"),
            None
        );
        assert_eq!(
            parse_entry("refs/heads/gh-readonly-queue/main/pr-4-zz", "main"),
            None
        );
        assert_eq!(parse_entry("refs/heads/feature/pr-4-ab", "main"), None);
        assert_eq!(queue_ref("main", Some(3)), "queue/main/pr-3");
        assert_eq!(queue_ref("main", None), "queue/main");
    }
}
