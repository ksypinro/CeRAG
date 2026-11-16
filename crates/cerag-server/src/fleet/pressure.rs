//! Backpressure (BP-26, INC-082): under load, shed backfill first, then delay precise indexing, then
//! embeddings. Lexical freshness is protected last: it is never shed.
//!
//! The level rises with the work queue's depth or the index's lag, whichever is worse, and falls only
//! when both are below 80% of the level's thresholds (hysteresis, so it does not flap).

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};

/// A kind of work, in shedding order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Reconciliation, backfill, re-indexing, migrations.
    Backfill,
    /// Precise (compiler-backed) indexing (BP-45).
    Precise,
    /// Embeddings (BP-29).
    Embeddings,
    /// The lexical layer of new commits: never shed.
    Lexical,
}

/// How much is shed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Everything runs.
    Normal = 0,
    /// Backfill waits.
    ShedBackfill = 1,
    /// And precise indexing.
    DelayPrecise = 2,
    /// And embeddings.
    DelayEmbeddings = 3,
}

impl Level {
    fn from_u8(v: u8) -> Self {
        match v {
            0 => Level::Normal,
            1 => Level::ShedBackfill,
            2 => Level::DelayPrecise,
            _ => Level::DelayEmbeddings,
        }
    }

    /// Whether work of `stage` runs at this level.
    pub fn admits(self, stage: Stage) -> bool {
        match stage {
            Stage::Lexical => true,
            Stage::Embeddings => self < Level::DelayEmbeddings,
            Stage::Precise => self < Level::DelayPrecise,
            Stage::Backfill => self < Level::ShedBackfill,
        }
    }
}

/// What the level is computed from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Signals {
    /// Work items waiting.
    pub depth: u64,
    /// The worst default-branch lag, seconds.
    pub lag_secs: u64,
}

/// `[fleet.backpressure]`: thresholds for levels 1 to 3, as (queue depth, lag seconds).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Thresholds {
    /// Shed backfill above.
    pub shed_backfill: (u64, u64),
    /// Delay precise indexing above.
    pub delay_precise: (u64, u64),
    /// Delay embeddings above.
    pub delay_embeddings: (u64, u64),
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            shed_backfill: (2_000, 120),
            delay_precise: (5_000, 300),
            delay_embeddings: (10_000, 600),
        }
    }
}

/// The current level.
#[derive(Debug, Default)]
pub struct Backpressure {
    /// Thresholds.
    pub thresholds: Thresholds,
    level: AtomicU8,
}

impl Backpressure {
    /// A controller with these thresholds.
    pub fn new(thresholds: Thresholds) -> Self {
        Self {
            thresholds,
            level: AtomicU8::new(0),
        }
    }

    /// The level.
    pub fn level(&self) -> Level {
        Level::from_u8(self.level.load(Ordering::Relaxed))
    }

    /// Whether work of `stage` runs now.
    pub fn admits(&self, stage: Stage) -> bool {
        self.level().admits(stage)
    }

    /// Updates the level from new signals; returns it.
    pub fn update(&self, s: Signals) -> Level {
        let t = &self.thresholds;
        let steps = [t.shed_backfill, t.delay_precise, t.delay_embeddings];
        let over =
            |(d, l): (u64, u64), f: f64| s.depth as f64 > d as f64 * f || s.lag_secs as f64 > l as f64 * f;
        let current = self.level.load(Ordering::Relaxed) as usize;
        // Highest level whose thresholds are crossed.
        let mut target = steps.iter().rposition(|t| over(*t, 1.0)).map_or(0, |i| i + 1);
        // Stay at a higher level until below 80% of its thresholds.
        if target < current && over(steps[current - 1], 0.8) {
            target = current;
        }
        self.level.store(target as u8, Ordering::Relaxed);
        Level::from_u8(target as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shedding_order_and_hysteresis() {
        let b = Backpressure::new(Thresholds::default());
        assert_eq!(
            b.update(Signals {
                depth: 10,
                lag_secs: 5
            }),
            Level::Normal
        );
        assert!(b.admits(Stage::Backfill));
        assert_eq!(
            b.update(Signals {
                depth: 2_500,
                lag_secs: 0
            }),
            Level::ShedBackfill
        );
        assert!(!b.admits(Stage::Backfill) && b.admits(Stage::Precise));
        // Lag alone raises it too.
        assert_eq!(
            b.update(Signals {
                depth: 0,
                lag_secs: 400
            }),
            Level::DelayPrecise
        );
        assert!(!b.admits(Stage::Precise) && b.admits(Stage::Embeddings));
        assert_eq!(
            b.update(Signals {
                depth: 20_000,
                lag_secs: 0
            }),
            Level::DelayEmbeddings
        );
        assert!(!b.admits(Stage::Embeddings));
        assert!(b.admits(Stage::Lexical), "lexical is never shed");
        // 9,000 is below the top threshold but above 80% of it: the level holds.
        assert_eq!(
            b.update(Signals {
                depth: 9_000,
                lag_secs: 0
            }),
            Level::DelayEmbeddings
        );
        assert_eq!(
            b.update(Signals {
                depth: 7_000,
                lag_secs: 0
            }),
            Level::DelayPrecise
        );
        assert_eq!(b.update(Signals::default()), Level::Normal);
    }
}
