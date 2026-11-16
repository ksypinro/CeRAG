//! Hot sets (BP-26, INC-080): what each tenant uses recently and often.
//!
//! Every query touches its repositories, files and symbols; each touch adds one to a score that decays
//! with a half-life (an hour by default), so the score reflects both recency and frequency. The top
//! repositories of a tenant are its hot set: their namespaces are evicted last on query nodes, and
//! predictable events pre-warm them:
//! - a pull request opening (the overlay's base generation);
//! - an agent run starting (the run's ref);
//! - a developer checking out a branch (reported by the daemon or IDE extension).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What is tracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A repository.
    Repo,
    /// A project within one.
    Project,
    /// A file (`repo:path`).
    File,
    /// A symbol (`repo:qualified name`).
    Symbol,
}

/// What the pipeline calls with a pre-warm event.
pub type WarmHook = std::sync::Arc<dyn Fn(&Warm) + Send + Sync>;

/// A predictable event that pre-warms.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Warm {
    /// A pull request opened or was updated.
    PullRequest {
        /// Repository.
        repo: String,
        /// Number.
        number: u64,
    },
    /// An agent run started on a ref.
    RunStarted {
        /// Repository.
        repo: String,
        /// Catalogue ref.
        ref_name: String,
    },
    /// A developer checked out a branch.
    Checkout {
        /// Repository.
        repo: String,
        /// Catalogue ref.
        ref_name: String,
    },
}

impl Warm {
    /// The repository.
    pub fn repo(&self) -> &str {
        match self {
            Warm::PullRequest { repo, .. } | Warm::RunStarted { repo, .. } | Warm::Checkout { repo, .. } => {
                repo
            }
        }
    }

    /// The catalogue ref to warm.
    pub fn ref_name(&self) -> String {
        match self {
            Warm::PullRequest { number, .. } => cerag_catalog::pull_request_ref(*number),
            Warm::RunStarted { ref_name, .. } | Warm::Checkout { ref_name, .. } => ref_name.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Score {
    value: f64,
    at: Instant,
}

/// One tenant's hot set.
#[derive(Debug)]
pub struct HotSet {
    half_life: Duration,
    scores: Mutex<HashMap<(Kind, String), Score>>,
    /// Entries kept per kind; the lowest scores are dropped beyond it.
    pub cap: usize,
}

impl Default for HotSet {
    fn default() -> Self {
        Self::new(Duration::from_secs(3600))
    }
}

impl HotSet {
    /// A hot set whose scores halve every `half_life`.
    pub fn new(half_life: Duration) -> Self {
        Self {
            half_life,
            scores: Mutex::new(HashMap::new()),
            cap: 10_000,
        }
    }

    fn decayed(&self, s: Score, now: Instant) -> f64 {
        let dt = now.saturating_duration_since(s.at).as_secs_f64();
        s.value * 0.5f64.powf(dt / self.half_life.as_secs_f64().max(1e-3))
    }

    /// Records a use.
    pub fn touch(&self, kind: Kind, id: &str) {
        self.touch_at(kind, id, Instant::now(), 1.0);
    }

    /// Records a use at `now` with a weight (pre-warm events weigh more than one query).
    pub fn touch_at(&self, kind: Kind, id: &str, now: Instant, weight: f64) {
        let mut m = self.scores.lock().unwrap_or_else(|e| e.into_inner());
        let key = (kind, id.to_string());
        let v = m.get(&key).map_or(0.0, |s| self.decayed(*s, now));
        m.insert(
            key,
            Score {
                value: v + weight,
                at: now,
            },
        );
        let n = m.keys().filter(|(k, _)| *k == kind).count();
        if n > self.cap {
            let mut of_kind: Vec<(f64, String)> = m
                .iter()
                .filter(|((k, _), _)| *k == kind)
                .map(|((_, id), s)| (self.decayed(*s, now), id.clone()))
                .collect();
            of_kind.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (_, id) in of_kind.into_iter().take(n - self.cap) {
                m.remove(&(kind, id));
            }
        }
    }

    /// The top `n` of a kind, highest score first.
    pub fn top(&self, kind: Kind, n: usize) -> Vec<(String, f64)> {
        self.top_at(kind, n, Instant::now())
    }

    /// [`HotSet::top`] at `now`.
    pub fn top_at(&self, kind: Kind, n: usize, now: Instant) -> Vec<(String, f64)> {
        let m = self.scores.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<(String, f64)> = m
            .iter()
            .filter(|((k, _), _)| *k == kind)
            .map(|((_, id), s)| (id.clone(), self.decayed(*s, now)))
            .collect();
        v.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        v.truncate(n);
        v
    }

    /// Whether `id` is among the top `n` of its kind.
    pub fn is_hot(&self, kind: Kind, id: &str, n: usize) -> bool {
        self.top(kind, n).iter().any(|(x, _)| x == id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_combine_frequency_and_recency() {
        let h = HotSet::new(Duration::from_secs(60));
        let t0 = Instant::now();
        // `old` was used ten times two hours ago; `new` twice just now.
        for _ in 0..10 {
            h.touch_at(Kind::Repo, "old", t0, 1.0);
        }
        let later = t0 + Duration::from_secs(7_200);
        h.touch_at(Kind::Repo, "new", later, 1.0);
        h.touch_at(Kind::Repo, "new", later, 1.0);
        let top = h.top_at(Kind::Repo, 2, later);
        assert_eq!(top[0].0, "new");
        assert!(top[1].1 < 1e-6);
        // Frequency wins at equal recency.
        h.touch_at(Kind::File, "a", later, 1.0);
        for _ in 0..3 {
            h.touch_at(Kind::File, "b", later, 1.0);
        }
        assert_eq!(h.top_at(Kind::File, 1, later)[0].0, "b");
    }

    #[test]
    fn the_set_is_bounded() {
        let h = HotSet {
            cap: 100,
            ..Default::default()
        };
        for i in 0..500 {
            h.touch(Kind::Symbol, &format!("s{i}"));
        }
        assert_eq!(h.top(Kind::Symbol, 1_000).len(), 100);
    }

    #[test]
    fn warm_events_name_their_ref() {
        let w = Warm::PullRequest {
            repo: "r".into(),
            number: 7,
        };
        assert_eq!(w.ref_name(), cerag_catalog::pull_request_ref(7));
        assert_eq!(w.repo(), "r");
    }
}
