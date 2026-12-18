//! A learned budget policy (CTX-076, BP-56): category reserves per task class from utilisation data
//! (CTX-052).
//!
//! The input is one record per pack item: its task class, budget category, tokens, and whether the run
//! used it (cited, opened or edited, as `cerag_eval.utilisation` judges). For each task class with
//! enough packs, a category's tuned reserve moves from the current reserve towards its share of the
//! *used* tokens, by a shrinkage weight `n / (n + prior_packs)`: a class seen in few packs barely moves.
//! Each category keeps a floor, and the reserves keep the current total, so the pooled pass
//! ([`crate::fit`]) still redistributes whatever a category leaves unused.

use crate::{Category, TaskClass};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One pack item's utilisation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    /// Which pack (any stable identity).
    pub pack: String,
    /// The pack's task class.
    pub class: TaskClass,
    /// The item's budget category.
    pub category: Category,
    /// Tokens the item took.
    pub tokens: u64,
    /// The run used it.
    pub used: bool,
}

/// Tuning settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Options {
    /// Fewest packs for a class to be tuned at all.
    pub min_packs: usize,
    /// Packs worth of weight the current reserves carry.
    pub prior_packs: f64,
    /// Least reserve of any category, as a share of the budget.
    pub floor: f64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            min_packs: 30,
            prior_packs: 50.0,
            floor: 0.02,
        }
    }
}

/// One class's tuned reserves.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Tuned {
    /// Reserves by [`Category::ALL`] order.
    pub reserves: [f64; 6],
    /// Packs seen.
    pub packs: usize,
    /// Weight given to the data.
    pub weight: f64,
    /// Share of the class's pack tokens that were used.
    pub utilisation: f64,
}

/// Tunes reserves per task class from utilisation records. Classes with fewer than
/// [`Options::min_packs`] packs are left out (they keep `current`).
pub fn tune(records: &[Usage], current: &[f64; 6], opts: &Options) -> BTreeMap<TaskClass, Tuned> {
    let total: f64 = current.iter().sum();
    let mut out = BTreeMap::new();
    for class in TaskClass::ALL {
        let rs: Vec<&Usage> = records.iter().filter(|u| u.class == class).collect();
        let packs: BTreeSet<&str> = rs.iter().map(|u| u.pack.as_str()).collect();
        if packs.len() < opts.min_packs {
            continue;
        }
        let mut used = [0f64; 6];
        let mut all = 0f64;
        for u in &rs {
            all += u.tokens as f64;
            if u.used {
                used[u.category as usize] += u.tokens as f64;
            }
        }
        let used_total: f64 = used.iter().sum();
        if used_total <= 0.0 {
            continue;
        }
        let weight = packs.len() as f64 / (packs.len() as f64 + opts.prior_packs);
        let mut r = [0f64; 6];
        for i in 0..6 {
            let target = used[i] / used_total * total;
            r[i] = (1.0 - weight) * current[i] + weight * target;
        }
        // Floors first; the categories above their floor share what is left of the total.
        let mut floored = [false; 6];
        for _ in 0..6 {
            for i in 0..6 {
                if r[i] < opts.floor {
                    r[i] = opts.floor;
                    floored[i] = true;
                }
            }
            let fixed: f64 = (0..6).filter(|i| floored[*i]).map(|i| r[i]).sum();
            let free: f64 = (0..6).filter(|i| !floored[*i]).map(|i| r[i]).sum();
            if free <= 0.0 {
                break;
            }
            let scale = (total - fixed) / free;
            for i in (0..6).filter(|i| !floored[*i]) {
                r[i] *= scale;
            }
            if r.iter().all(|x| *x >= opts.floor - 1e-12) {
                break;
            }
        }
        for x in &mut r {
            *x = (*x * 1e4).round() / 1e4;
        }
        out.insert(
            class,
            Tuned {
                reserves: r,
                packs: packs.len(),
                weight,
                utilisation: used_total / all.max(1.0),
            },
        );
    }
    out
}

/// The `budget.reserves_by_class` block of a rules file for tuned reserves.
pub fn to_yaml(tuned: &BTreeMap<TaskClass, Tuned>) -> String {
    let mut s = String::from("  reserves_by_class:\n");
    for (class, t) in tuned {
        s.push_str(&format!(
            "    {}:  # {} packs, weight {:.2}, {:.0}% of tokens used\n",
            class.name(),
            t.packs,
            t.weight,
            t.utilisation * 100.0
        ));
        for (i, c) in Category::ALL.iter().enumerate() {
            s.push_str(&format!("      {}: {}\n", c.name(), t.reserves[i]));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packs(class: TaskClass, n: usize, used_tests: bool) -> Vec<Usage> {
        let mut v = Vec::new();
        for p in 0..n {
            for (cat, used) in [
                (Category::Seeds, true),
                (Category::Definitions, true),
                (Category::Usages, false),
                (Category::Tests, used_tests),
                (Category::ConfigDocs, false),
                (Category::History, false),
            ] {
                v.push(Usage {
                    pack: format!("{}-{p}", class.name()),
                    class,
                    category: cat,
                    tokens: 100,
                    used,
                });
            }
        }
        v
    }

    #[test]
    fn reserves_move_towards_used_tokens_by_the_amount_of_data() {
        let current = [0.45, 0.20, 0.12, 0.10, 0.08, 0.05];
        let mut records = packs(TaskClass::T5, 200, true);
        records.extend(packs(TaskClass::T2, 10, false));
        let t = tune(&records, &current, &Options::default());
        assert!(!t.contains_key(&TaskClass::T2), "too few packs");
        let r = t[&TaskClass::T5].reserves;
        assert!((r.iter().sum::<f64>() - 1.0).abs() < 1e-3, "{r:?}");
        // Tests were used in debugging packs: their reserve grows; unused categories shrink to the floor
        // side but never below it.
        assert!(r[Category::Tests as usize] > 0.10 + 0.1, "{r:?}");
        assert!(r[Category::History as usize] >= 0.02 && r[Category::History as usize] < 0.05);
        let fewer = tune(&packs(TaskClass::T5, 40, true), &current, &Options::default());
        assert!(fewer[&TaskClass::T5].reserves[Category::Tests as usize] < r[Category::Tests as usize]);
        let yaml = to_yaml(&t);
        let rules = crate::Rules::parse(&format!("version: 1\nseed_kinds: {{}}\nbudget:\n{yaml}")).unwrap();
        assert_eq!(rules.policy(TaskClass::T5).reserves, r);
        assert_eq!(rules.policy(TaskClass::T2).reserves, rules.budget.reserves);
    }
}
