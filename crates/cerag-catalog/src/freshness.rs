//! Watermarks and freshness (BP-25: INC-050, INC-051).
//!
//! For each ref, the watermark compares the newest head the code host reported (the latest
//! observation) with the head of the newest published generation:
//! - **lag in commits**, counted by the caller's Git (the pipeline's mirror);
//! - **lag in seconds**, from the first observation the index has not caught up with;
//! - **per layer**: for each layer, the newest generation of the ref in which it is ready, so a layer
//!   that is built later (vectors, precise references) shows its own lag.
//!
//! A policy classifies each ref `fresh`, `lagging` or `stale`; the [`Monitor`] raises an alarm when a
//! ref's class worsens and a recovery when it improves.

use crate::store::CatalogStore;
use crate::{CatalogError, LayerState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

type Result<T> = std::result::Result<T, CatalogError>;

/// How far behind a ref is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    /// Caught up, or behind by less than the lagging threshold.
    Fresh,
    /// Behind by more than the lagging threshold.
    Lagging,
    /// Behind by more than a stale threshold.
    Stale,
}

impl Freshness {
    /// The name.
    pub fn as_str(self) -> &'static str {
        match self {
            Freshness::Fresh => "fresh",
            Freshness::Lagging => "lagging",
            Freshness::Stale => "stale",
        }
    }
}

/// Thresholds (INC-050). Defaults: lagging above 2 minutes, stale above 15 minutes or 20 commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Lagging above this many seconds behind.
    #[serde(default = "lagging")]
    pub lagging_secs: u64,
    /// Stale above this many seconds behind.
    #[serde(default = "stale")]
    pub stale_secs: u64,
    /// Stale above this many commits behind.
    #[serde(default = "commits")]
    pub stale_commits: u64,
}

fn lagging() -> u64 {
    120
}
fn stale() -> u64 {
    900
}
fn commits() -> u64 {
    20
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            lagging_secs: lagging(),
            stale_secs: stale(),
            stale_commits: commits(),
        }
    }
}

impl Policy {
    /// The class of a lag.
    pub fn classify(&self, lag_secs: u64, lag_commits: Option<u64>) -> Freshness {
        if lag_secs > self.stale_secs || lag_commits.is_some_and(|c| c > self.stale_commits) {
            Freshness::Stale
        } else if lag_secs > self.lagging_secs {
            Freshness::Lagging
        } else {
            Freshness::Fresh
        }
    }
}

/// One layer's watermark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerMark {
    /// Layer name: `lexical`, `link` (graph), `vector`, `precise`, …
    pub layer: String,
    /// The newest generation of the ref in which it is ready.
    pub generation: Option<String>,
    /// That generation's commit.
    pub commit: Option<String>,
    /// Whether that commit is the observed head.
    pub caught_up: bool,
}

/// A ref's watermark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Watermark {
    /// Repository.
    pub repo: String,
    /// Catalogue ref.
    pub ref_name: String,
    /// The newest head the host reported.
    pub observed: Option<String>,
    /// When it was reported (Unix seconds).
    pub observed_at: Option<u64>,
    /// The published generation.
    pub generation: Option<String>,
    /// Its commit.
    pub published: Option<String>,
    /// Commits between the published and the observed head, when counted.
    pub lag_commits: Option<u64>,
    /// Seconds since the index first fell behind; 0 when caught up.
    pub lag_secs: u64,
    /// Class.
    pub freshness: Freshness,
    /// Per layer.
    pub layers: Vec<LayerMark>,
}

/// The layers watermarks report (INC-051): the lexical index, the graph, vectors and precise
/// references. Others in a record are reported too.
pub const LAYERS: &[&str] = &["lexical", "link", "vector", "precise"];

/// Computes a ref's watermark at `now`. `count` counts commits from the first commit to the second
/// (`git rev-list --count A..B`), or `None` when it cannot tell.
pub fn watermark(
    store: &dyn CatalogStore,
    repo: &str,
    ref_name: &str,
    policy: &Policy,
    now: u64,
    count: &dyn Fn(&str, &str) -> Option<u64>,
) -> Result<Watermark> {
    let observations = store.observations_at(repo, ref_name)?;
    let state = store.resolve(repo, ref_name)?;
    let current = match &state {
        Some(s) => store.generation(&s.generation)?,
        None => None,
    };
    let published = current.as_ref().map(|g| g.commit.clone());
    let (observed, observed_at) = match observations.last() {
        Some((c, t)) => (Some(c.clone()), Some(*t)),
        None => (published.clone(), None),
    };
    // Since when the index has been behind: the first observation after the published commit was
    // last observed (or, if it never was, after the generation was created) that names another
    // commit.
    let caught_up = observed == published;
    let lag_secs = if caught_up || observed.is_none() {
        0
    } else {
        let last_seen = published
            .as_ref()
            .and_then(|p| observations.iter().rposition(|(c, _)| c == p));
        let from = match last_seen {
            Some(i) => observations[i + 1..]
                .iter()
                .find(|(c, _)| Some(c) != published.as_ref()),
            None => {
                let created = current.as_ref().map_or(0, |g| g.created_at_unix);
                observations
                    .iter()
                    .find(|(c, t)| *t >= created && Some(c) != published.as_ref())
                    .or(observations.last())
            }
        };
        from.map_or(0, |(_, t)| now.saturating_sub(*t))
    };
    let lag_commits = match (&published, &observed) {
        (Some(p), Some(o)) if p == o => Some(0),
        (Some(p), Some(o)) => count(p, o),
        _ => None,
    };
    // Per layer: walk the ref's history from the newest move back.
    let mut marks: BTreeMap<String, LayerMark> = LAYERS
        .iter()
        .map(|l| {
            (
                l.to_string(),
                LayerMark {
                    layer: l.to_string(),
                    generation: None,
                    commit: None,
                    caught_up: false,
                },
            )
        })
        .collect();
    if let Some(g) = &current {
        for l in g.layers.keys() {
            marks.entry(l.clone()).or_insert_with(|| LayerMark {
                layer: l.clone(),
                generation: None,
                commit: None,
                caught_up: false,
            });
        }
        let mut chain: Vec<String> = vec![g.id.clone()];
        for m in store.history(repo, ref_name)?.iter().rev() {
            if !chain.contains(&m.to) {
                chain.push(m.to.clone());
            }
        }
        for id in chain {
            let Some(rec) = store.generation(&id)? else {
                continue;
            };
            for (layer, st) in &rec.layers {
                if *st == LayerState::Ready
                    && let Some(m) = marks.get_mut(layer)
                    && m.generation.is_none()
                {
                    m.generation = Some(rec.id.clone());
                    m.commit = Some(rec.commit.clone());
                }
            }
            if marks.values().all(|m| m.generation.is_some()) {
                break;
            }
        }
    }
    for m in marks.values_mut() {
        m.caught_up = m.commit.is_some() && m.commit == observed;
    }
    let freshness = if published.is_none() && observed.is_some() {
        // Observed but never indexed: as stale as its age says.
        policy.classify(observed_at.map_or(0, |t| now.saturating_sub(t)), None)
    } else {
        policy.classify(lag_secs, lag_commits)
    };
    Ok(Watermark {
        repo: repo.into(),
        ref_name: ref_name.into(),
        observed,
        observed_at,
        generation: current.map(|g| g.id),
        published,
        lag_commits,
        lag_secs,
        freshness,
        layers: marks.into_values().collect(),
    })
}

/// Watermarks of every published ref of a repository.
pub fn watermarks(
    store: &dyn CatalogStore,
    repo: &str,
    policy: &Policy,
    now: u64,
    count: &dyn Fn(&str, &str) -> Option<u64>,
) -> Result<Vec<Watermark>> {
    store
        .refs(repo)?
        .into_iter()
        .map(|(r, _)| watermark(store, repo, &r, policy, now, count))
        .collect()
}

/// A change of a ref's class.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transition {
    /// Repository.
    pub repo: String,
    /// Ref.
    pub ref_name: String,
    /// Previous class (`fresh` for a ref seen for the first time).
    pub from: Freshness,
    /// New class.
    pub to: Freshness,
    /// The watermark that caused it.
    pub lag_secs: u64,
    /// Commits behind, when counted.
    pub lag_commits: Option<u64>,
}

impl Transition {
    /// Whether it is an alarm (worse) rather than a recovery.
    pub fn is_alarm(&self) -> bool {
        self.to > self.from
    }
}

/// Remembers each ref's class and reports changes (freshness alarms, INC-050).
#[derive(Debug, Default)]
pub struct Monitor {
    last: Mutex<HashMap<(String, String), Freshness>>,
}

impl Monitor {
    /// Records `marks`; returns the class changes.
    pub fn observe(&self, marks: &[Watermark]) -> Vec<Transition> {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for w in marks {
            let key = (w.repo.clone(), w.ref_name.clone());
            let before = last.insert(key, w.freshness).unwrap_or(Freshness::Fresh);
            if before != w.freshness {
                out.push(Transition {
                    repo: w.repo.clone(),
                    ref_name: w.ref_name.clone(),
                    from: before,
                    to: w.freshness,
                    lag_secs: w.lag_secs,
                    lag_commits: w.lag_commits,
                });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Catalog;
    use crate::store::conformance::record;

    fn none(_: &str, _: &str) -> Option<u64> {
        None
    }

    #[test]
    fn classes_follow_the_policy() {
        let p = Policy::default();
        assert_eq!(p.classify(0, Some(0)), Freshness::Fresh);
        assert_eq!(p.classify(120, None), Freshness::Fresh);
        assert_eq!(p.classify(121, None), Freshness::Lagging);
        assert_eq!(p.classify(901, None), Freshness::Stale);
        assert_eq!(p.classify(5, Some(21)), Freshness::Stale);
    }

    #[test]
    fn lag_counts_from_the_first_unindexed_observation() {
        let c = Catalog::in_memory().unwrap();
        let g = record("r", "c1", "x", 1);
        c.publish(&g, "HEAD", None).unwrap();
        c.observe("r", "HEAD", "c1").unwrap();
        let now = crate::catalog::now();
        let w = watermark(&c, "r", "HEAD", &Policy::default(), now, &none).unwrap();
        assert_eq!(
            (w.lag_secs, w.lag_commits, w.freshness),
            (0, Some(0), Freshness::Fresh)
        );
        c.observe("r", "HEAD", "c2").unwrap();
        c.observe("r", "HEAD", "c3").unwrap();
        let count = |a: &str, b: &str| (a == "c1" && b == "c3").then_some(2);
        let w = watermark(&c, "r", "HEAD", &Policy::default(), now + 200, &count).unwrap();
        assert_eq!(w.observed.as_deref(), Some("c3"));
        assert_eq!(w.lag_commits, Some(2));
        assert!((199..=201).contains(&w.lag_secs), "{}", w.lag_secs);
        assert_eq!(w.freshness, Freshness::Lagging);
        let w = watermark(&c, "r", "HEAD", &Policy::default(), now + 1000, &count).unwrap();
        assert_eq!(w.freshness, Freshness::Stale);
        // Layers: the generation's layers are ready at c1, behind the observed c3.
        let lex = w.layers.iter().find(|l| l.layer == "lexical").unwrap();
        assert!(!lex.caught_up);
    }

    #[test]
    fn the_monitor_reports_changes_once() {
        let m = Monitor::default();
        let mut w = Watermark {
            repo: "r".into(),
            ref_name: "HEAD".into(),
            observed: None,
            observed_at: None,
            generation: None,
            published: None,
            lag_commits: None,
            lag_secs: 0,
            freshness: Freshness::Fresh,
            layers: vec![],
        };
        assert!(m.observe(std::slice::from_ref(&w)).is_empty());
        w.freshness = Freshness::Lagging;
        let t = m.observe(std::slice::from_ref(&w));
        assert_eq!(t.len(), 1);
        assert!(t[0].is_alarm());
        assert!(m.observe(std::slice::from_ref(&w)).is_empty());
        w.freshness = Freshness::Fresh;
        assert!(!m.observe(std::slice::from_ref(&w))[0].is_alarm());
    }
}
