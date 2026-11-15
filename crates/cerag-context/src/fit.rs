//! Stage 5: budget fitting (CTX-030 to CTX-035).
//!
//! Every candidate can be shown at the levels its cap and content allow. The fitter repeatedly takes
//! the step with the best marginal utility per token — adding a candidate at some level, or upgrading
//! it to a richer one — until nothing more fits:
//!
//! 1. first within each category's reserve (seeds 45%, definitions 20%, ... of the budget);
//! 2. then with the reserves pooled, so unused reserve is redistributed.
//!
//! A step's cost includes what it requires (CTX-033): the enclosing type of a member, the callee of a
//! call site and the subject of a test, each at signature level or richer. When an item is shown with
//! its body, the symbols it uses are added at signature level, most central first, budget permitting.
//! An item whose range lies inside another shown in full is covered by it and costs nothing.

use crate::expand::Candidate;
use crate::rules::Policy;
use crate::{Category, Level};
use std::collections::{BinaryHeap, HashMap};

/// Costs of candidates' representations, and of file headers.
pub trait Costs {
    /// Tokens of candidate `i` at `level`, or `None` when it has no such level.
    fn cost(&mut self, i: usize, level: Level) -> Option<u64>;
    /// The levels candidate `i` can be shown at, richest first.
    fn levels(&mut self, i: usize) -> Vec<Level>;
    /// Tokens of the header of the group of `path`.
    fn file_cost(&mut self, path: &str) -> u64;
}

/// The fitter's decision for one candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// The level shown, or `None`.
    pub level: Option<Level>,
    /// Tokens at that level.
    pub tokens: u64,
    /// The candidate whose full range covers this one.
    pub covered_by: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Step {
    ratio: f64,
    i: usize,
    to: Level,
}

impl Eq for Step {}

impl Ord for Step {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.ratio
            .total_cmp(&o.ratio)
            .then(o.i.cmp(&self.i))
            .then(o.to.cmp(&self.to))
    }
}

impl PartialOrd for Step {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

/// The fitting state.
pub struct Fitter<'a, C: Costs> {
    cands: &'a [Candidate],
    costs: &'a mut C,
    policy: &'a Policy,
    budget: u64,
    /// Decisions, by candidate.
    pub choices: Vec<Choice>,
    used: u64,
    cat_used: [u64; 6],
    files: HashMap<String, usize>,
    reserves: [u64; 6],
}

fn value(policy: &Policy, l: Level) -> f64 {
    policy.levels[l as usize]
}

impl<'a, C: Costs> Fitter<'a, C> {
    /// A fitter for `budget` tokens of items (headers of the pack excluded).
    pub fn new(cands: &'a [Candidate], costs: &'a mut C, policy: &'a Policy, budget: u64) -> Self {
        let mut reserves = [0u64; 6];
        for (i, r) in policy.reserves.iter().enumerate() {
            reserves[i] = (budget as f64 * r).floor() as u64;
        }
        Self {
            cands,
            costs,
            policy,
            budget,
            choices: vec![
                Choice {
                    level: None,
                    tokens: 0,
                    covered_by: None,
                };
                cands.len()
            ],
            used: 0,
            cat_used: [0; 6],
            files: HashMap::new(),
            reserves,
        }
    }

    /// Tokens used so far.
    pub fn used(&self) -> u64 {
        self.used
    }

    fn eligible(&self, i: usize) -> bool {
        let c = &self.cands[i];
        c.dropped.is_none() && c.utility() >= self.policy.min_utility
    }

    /// Whether a requirement is met: shown at signature level or richer, or covered by a full range.
    fn satisfied(&self, r: usize) -> bool {
        match (&self.choices[r].level, self.choices[r].covered_by) {
            (Some(l), _) if *l <= Level::Signature => true,
            (_, Some(_)) => true,
            _ => false,
        }
    }

    /// The cheapest level of `r` that satisfies a requirement, with its cost.
    fn requirement_level(&mut self, r: usize) -> Option<(Level, u64)> {
        let levels = self.costs.levels(r);
        levels
            .into_iter()
            .filter(|l| *l <= Level::Signature)
            .filter_map(|l| self.costs.cost(r, l).map(|c| (l, c)))
            .min_by_key(|x| (x.1, std::cmp::Reverse(x.0)))
    }

    /// Unmet requirements of `i`, transitively, with the level and cost that would meet each.
    fn plan_requirements(&mut self, i: usize) -> Option<Vec<(usize, Level, u64)>> {
        let mut out: Vec<(usize, Level, u64)> = Vec::new();
        let mut stack = vec![i];
        let mut seen = vec![i];
        while let Some(x) = stack.pop() {
            for &r in &self.cands[x].requires {
                if seen.contains(&r) {
                    continue;
                }
                seen.push(r);
                if self.satisfied(r) {
                    continue;
                }
                if self.cands[r].dropped.is_some() {
                    return None;
                }
                let (l, c) = self.requirement_level(r)?;
                out.push((r, l, c));
                stack.push(r);
            }
        }
        Some(out)
    }

    /// Header tokens of the files among `paths` that have no item yet.
    fn file_delta(&mut self, paths: &[&str]) -> u64 {
        let mut new: Vec<&str> = Vec::new();
        for p in paths {
            if !self.files.contains_key(*p) && !new.contains(p) {
                new.push(p);
            }
        }
        new.iter().map(|p| self.costs.file_cost(p)).sum()
    }

    /// The marginal (gain, cost, own-category cost, requirements) of taking `i` to `to`.
    #[allow(clippy::type_complexity)]
    fn evaluate(&mut self, i: usize, to: Level) -> Option<(f64, u64, u64, Vec<(usize, Level, u64)>)> {
        let cur = self.choices[i].level;
        if cur.is_some_and(|c| c <= to) || self.choices[i].covered_by.is_some() {
            return None;
        }
        let to_cost = self.costs.cost(i, to)?;
        let cur_cost = self.choices[i].tokens;
        let u = self.cands[i].utility();
        let mut gain = u * (value(self.policy, to) - cur.map(|c| value(self.policy, c)).unwrap_or(0.0));
        let reqs = if to <= Level::Signature {
            self.plan_requirements(i)?
        } else {
            Vec::new()
        };
        let mut cost = to_cost.saturating_sub(cur_cost);
        let mut paths: Vec<String> = reqs.iter().map(|r| self.cands[r.0].path.clone()).collect();
        if cur.is_none() {
            paths.push(self.cands[i].path.clone());
        }
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        cost += self.file_delta(&refs);
        for &(r, l, c) in &reqs {
            cost += c;
            gain += self.cands[r].utility() * value(self.policy, l);
        }
        let own = to_cost.saturating_sub(cur_cost);
        Some((gain, cost.max(1), own, reqs))
    }

    fn set(&mut self, i: usize, to: Level, tokens: u64) {
        let cat = self.cands[i].category as usize;
        let prev = self.choices[i].tokens;
        if self.choices[i].level.is_none() {
            let p = self.cands[i].path.clone();
            if !self.files.contains_key(&p) {
                self.used += self.costs.file_cost(&p);
            }
            *self.files.entry(p).or_default() += 1;
        }
        self.used = self.used - prev + tokens;
        self.cat_used[cat] = self.cat_used[cat] - prev + tokens;
        self.choices[i].level = Some(to);
        self.choices[i].tokens = tokens;
        // Items inside a range shown in full are covered by it.
        if to == Level::Full {
            let (p, a, b) = (&self.cands[i].path, self.cands[i].start, self.cands[i].end);
            let inside: Vec<usize> = (0..self.cands.len())
                .filter(|&j| {
                    j != i && self.cands[j].path == *p && self.cands[j].start >= a && self.cands[j].end <= b
                })
                .collect();
            for j in inside {
                self.uncover(j);
                self.choices[j].covered_by = Some(i);
            }
        }
    }

    fn uncover(&mut self, j: usize) {
        if let Some(_l) = self.choices[j].level.take() {
            let t = self.choices[j].tokens;
            let cat = self.cands[j].category as usize;
            self.used -= t;
            self.cat_used[cat] -= t;
            self.choices[j].tokens = 0;
            let p = self.cands[j].path.clone();
            if let Some(n) = self.files.get_mut(&p) {
                *n -= 1;
                if *n == 0 {
                    self.files.remove(&p);
                    self.used -= self.costs.file_cost(&p);
                }
            }
        }
    }

    fn push_steps(&mut self, heap: &mut BinaryHeap<Step>, i: usize) {
        if !self.eligible(i) {
            return;
        }
        for to in self.costs.levels(i) {
            if let Some((gain, cost, _, _)) = self.evaluate(i, to) {
                heap.push(Step {
                    ratio: gain / cost as f64,
                    i,
                    to,
                });
            }
        }
    }

    fn run(&mut self, reserved: bool) {
        let mut heap = BinaryHeap::new();
        for i in 0..self.cands.len() {
            self.push_steps(&mut heap, i);
        }
        while let Some(s) = heap.pop() {
            let Some((gain, cost, own, reqs)) = self.evaluate(s.i, s.to) else {
                continue;
            };
            let ratio = gain / cost as f64;
            if ratio + 1e-12 < s.ratio {
                // Stale: the state changed since this step was valued.
                heap.push(Step { ratio, ..s });
                continue;
            }
            if self.used + cost > self.budget {
                continue;
            }
            let cat = self.cands[s.i].category as usize;
            if reserved && self.cat_used[cat] + own > self.reserves[cat] {
                continue;
            }
            for (r, l, c) in reqs {
                self.set(r, l, c);
            }
            let tokens = self.costs.cost(s.i, s.to).unwrap_or(0);
            self.set(s.i, s.to, tokens);
            if s.to <= Level::Elided {
                self.add_uses(s.i);
            }
            self.push_steps(&mut heap, s.i);
        }
    }

    /// The symbols an item shown with its body uses, at signature level, most central first (CTX-033).
    fn add_uses(&mut self, i: usize) {
        let mut uses = self.cands[i].uses.clone();
        uses.sort_by(|&a, &b| {
            self.cands[b]
                .centrality
                .total_cmp(&self.cands[a].centrality)
                .then(a.cmp(&b))
        });
        for u in uses {
            if self.satisfied(u) || !self.eligible(u) {
                continue;
            }
            let Some((_, cost, _, reqs)) = self.evaluate(u, Level::Signature) else {
                continue;
            };
            if self.used + cost > self.budget {
                continue;
            }
            for (r, l, c) in reqs {
                self.set(r, l, c);
            }
            let tokens = self.costs.cost(u, Level::Signature).unwrap_or(0);
            self.set(u, Level::Signature, tokens);
        }
    }

    /// Fits: within reserves, then with reserves pooled.
    pub fn fit(mut self) -> Vec<Choice> {
        self.run(true);
        self.run(false);
        self.choices
    }
}

/// Drops items whose requirements are not shown, until none is left (CTX-033).
pub fn enforce(cands: &[Candidate], choices: &mut [Choice]) {
    loop {
        let mut changed = false;
        for i in 0..cands.len() {
            let Some(l) = choices[i].level else { continue };
            if l == Level::Name {
                continue;
            }
            let unmet = cands[i].requires.iter().any(|&r| {
                !(choices[r].level.is_some_and(|x| x <= Level::Signature)
                    || choices[r]
                        .covered_by
                        .is_some_and(|c| choices[c].level == Some(Level::Full)))
            });
            if unmet {
                choices[i].level = None;
                choices[i].tokens = 0;
                changed = true;
            }
        }
        // A cover that is no longer full covers nothing.
        for i in 0..cands.len() {
            if let Some(c) = choices[i].covered_by
                && choices[c].level != Some(Level::Full)
            {
                choices[i].covered_by = None;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// The category reserves in tokens, for the record.
pub fn reserves(policy: &Policy, budget: u64) -> Vec<(Category, u64)> {
    Category::ALL
        .iter()
        .map(|c| (*c, (budget as f64 * policy.reserves[*c as usize]).floor() as u64))
        .collect()
}
