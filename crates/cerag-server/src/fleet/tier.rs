//! Index tiering by path for class XL repositories (BP-55, NFR-020).
//!
//! A class XL repository (up to 10 million files) has over a thousand lexical shards. Searching every
//! shard for every query would need every shard decoded in memory across the fleet, and would make each
//! query's cost grow with the repository. Shards are contiguous path ranges, so the fleet tiers them by
//! path instead:
//! - **hot** units hold the paths queries actually use: those the hot set has seen (files opened, hits
//!   returned) and the repository's configured hot prefixes. They are searched by every query and kept
//!   in memory;
//! - **cold** units hold the rest. They are searched only when a query is scoped to their paths
//!   (`under`), and are then loaded on demand through the cold tier (disk, else object storage). A query
//!   that leaves cold units out says how many, so an answer is never silently partial.
//!
//! Repositories below [`TierOptions::min_units`] are not tiered: every query searches all their units.

use super::hotset::{HotSet, Kind};
use super::shard::Unit;
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_catalog::GenerationRecord;
use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex};

/// Tiering settings.
#[derive(Debug, Clone)]
pub struct TierOptions {
    /// Repositories with fewer units are searched whole.
    pub min_units: usize,
    /// At most this many hot units per repository (the memory budget, in shards).
    pub hot_units: usize,
    /// Hot files considered per repository when choosing hot units.
    pub hot_files: usize,
    /// Configured hot prefixes, by repository (`repo` → [`services/payments/`, …]).
    pub hot_paths: HashMap<String, Vec<String>>,
}

impl Default for TierOptions {
    fn default() -> Self {
        Self {
            min_units: 256,
            hot_units: 128,
            hot_files: 4_096,
            hot_paths: HashMap::new(),
        }
    }
}

/// The first and last path of each unit of one generation, in unit order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierMap {
    /// The generation.
    pub generation: String,
    /// `(first, last)` path of each unit.
    pub ranges: Vec<(String, String)>,
}

impl TierMap {
    /// Builds the map by decoding each shard once (done when a generation is published or first
    /// tiered, not per query).
    pub fn build(store: &dyn SegmentStore, rec: &GenerationRecord) -> Result<Self, String> {
        let mut ranges = Vec::new();
        for key in rec.indexes.get("lexical").cloned().unwrap_or_default() {
            let k = SegmentKey::from_hex(&key).ok_or_else(|| format!("bad shard key {key}"))?;
            let object = store
                .get_raw(&k)
                .map_err(|e| e.to_string())?
                .ok_or_else(|| format!("shard {key} is missing"))?;
            let shard: cerag_lexical::Shard = cerag_cas::decode(&object).map_err(|e| e.to_string())?;
            let first = shard.docs.first().map(|d| d.path.clone()).unwrap_or_default();
            let last = shard.docs.last().map(|d| d.path.clone()).unwrap_or_default();
            ranges.push((first, last));
        }
        Ok(Self {
            generation: rec.id.clone(),
            ranges,
        })
    }

    /// The unit holding `path`, if any (units are in path order).
    pub fn unit_of(&self, path: &str) -> Option<u32> {
        let i = self.ranges.partition_point(|(_, last)| last.as_str() < path);
        self.ranges
            .get(i)
            .filter(|(first, _)| first.as_str() <= path)
            .map(|_| i as u32)
    }

    /// Units that may hold a path under `prefix`.
    pub fn under(&self, prefix: &str) -> Vec<u32> {
        self.ranges
            .iter()
            .enumerate()
            .filter(|(_, (first, last))| {
                // The range [first, last] meets [prefix, prefix + U+10FFFF).
                last.as_str() >= prefix && (first.as_str() <= prefix || first.starts_with(prefix))
            })
            .map(|(i, _)| i as u32)
            .collect()
    }
}

/// Which units a query searches.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    /// Units searched.
    pub searched: Vec<Unit>,
    /// Units left out (cold, not in the query's paths).
    pub cold: Vec<Unit>,
}

/// Path tiering for a fleet: tier maps per generation, and the heat of paths.
pub struct Tiering {
    opts: TierOptions,
    maps: Mutex<HashMap<String, Arc<TierMap>>>,
    heat: HotSet,
}

impl std::fmt::Debug for Tiering {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tiering").field("opts", &self.opts).finish()
    }
}

impl Tiering {
    /// Tiering with these settings.
    pub fn new(opts: TierOptions) -> Self {
        Self {
            opts,
            maps: Mutex::new(HashMap::new()),
            heat: HotSet::default(),
        }
    }

    /// The settings.
    pub fn options(&self) -> &TierOptions {
        &self.opts
    }

    /// Records a generation's map.
    pub fn insert(&self, map: TierMap) {
        let mut m = self.maps.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 10_000 {
            m.clear();
        }
        m.insert(map.generation.clone(), Arc::new(map));
    }

    /// A generation's map, if recorded.
    pub fn map(&self, generation: &str) -> Option<Arc<TierMap>> {
        self.maps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(generation)
            .cloned()
    }

    /// Records that a path was used (a hit returned, a file opened).
    pub fn touch(&self, repo: &str, path: &str) {
        self.heat.touch(Kind::File, &format!("{repo}:{path}"));
    }

    /// The units of `rec` a query searches. Without a map, or below the tiering threshold, every unit.
    /// With `under`, the units that may hold paths under it, hot or cold. Otherwise the hot units.
    pub fn plan(&self, rec: &GenerationRecord, units: Vec<Unit>, under: Option<&str>) -> Plan {
        let Some(map) = self.map(&rec.id).filter(|m| m.ranges.len() == units.len()) else {
            return Plan {
                searched: units,
                cold: Vec::new(),
            };
        };
        if units.len() < self.opts.min_units {
            return Plan {
                searched: units,
                cold: Vec::new(),
            };
        }
        let chosen: BTreeSet<u32> = match under {
            Some(p) => map.under(p).into_iter().collect(),
            None => self.hot(&rec.repo, &map),
        };
        let (searched, cold) = units.into_iter().partition(|u| chosen.contains(&u.index));
        Plan { searched, cold }
    }

    /// The hot units of a repository: those holding its configured prefixes, then those holding its
    /// hottest files, up to the budget. With neither, the first units by path (a cold start is
    /// bounded too; `under` reaches the rest).
    pub fn hot(&self, repo: &str, map: &TierMap) -> BTreeSet<u32> {
        let mut out = BTreeSet::new();
        for p in self.opts.hot_paths.get(repo).into_iter().flatten() {
            for u in map.under(p) {
                if out.len() >= self.opts.hot_units {
                    return out;
                }
                out.insert(u);
            }
        }
        let prefix = format!("{repo}:");
        for (id, _) in self.heat.top(Kind::File, self.opts.hot_files) {
            if out.len() >= self.opts.hot_units {
                break;
            }
            if let Some(u) = id.strip_prefix(&prefix).and_then(|p| map.unit_of(p)) {
                out.insert(u);
            }
        }
        if out.is_empty() {
            out.extend((0..map.ranges.len().min(self.opts.hot_units)).map(|i| i as u32));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(n: usize) -> TierMap {
        TierMap {
            generation: "g".into(),
            ranges: (0..n)
                .map(|i| (format!("src/m{i:03}/a.py"), format!("src/m{i:03}/z.py")))
                .collect(),
        }
    }

    #[test]
    fn units_are_found_by_path_and_prefix() {
        let m = map(10);
        assert_eq!(m.unit_of("src/m003/b.py"), Some(3));
        assert_eq!(m.unit_of("src/m003/zz.py"), None, "between units");
        assert_eq!(m.unit_of("aaa"), None);
        assert_eq!(m.under("src/m004/"), vec![4]);
        assert_eq!(m.under("src/").len(), 10);
        assert!(m.under("tests/").is_empty());
        // A prefix inside a range.
        let wide = TierMap {
            generation: "g".into(),
            ranges: vec![("a/1".into(), "c/9".into()), ("d/1".into(), "f/9".into())],
        };
        assert_eq!(wide.under("b/"), vec![0]);
        assert_eq!(wide.under("e/x"), vec![1]);
    }

    #[test]
    fn hot_units_follow_configured_prefixes_then_heat_within_the_budget() {
        let mut opts = TierOptions {
            min_units: 4,
            hot_units: 3,
            ..Default::default()
        };
        opts.hot_paths.insert("r".into(), vec!["src/m001/".into()]);
        let t = Tiering::new(opts);
        let m = map(10);
        t.touch("r", "src/m007/c.py");
        t.touch("r", "src/m007/c.py");
        t.touch("r", "src/m005/c.py");
        t.touch("other", "src/m009/c.py");
        assert_eq!(t.hot("r", &m), BTreeSet::from([1, 5, 7]));
        // Cold start: the first units, bounded.
        let cold = Tiering::new(TierOptions {
            min_units: 4,
            hot_units: 2,
            ..Default::default()
        });
        assert_eq!(cold.hot("r", &m), BTreeSet::from([0, 1]));
    }
}
