//! The cost meter (CON-023, NFR-050).
//!
//! Every billable unit (model tokens, embedding tokens, rerank calls, sandbox seconds, storage,
//! egress) is recorded with who it is attributed to. The meter keeps an in-memory ledger that can be
//! aggregated by tenant, repository, task class or task, and emits each record as a span event so a
//! backend can aggregate across processes (BP-27). Prices come from a price reference supplied by the
//! caller; when a price is unknown, units are still recorded and the cost is reported as unknown.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Mutex;

/// What was consumed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostKind {
    /// Model input tokens.
    ModelInputTokens,
    /// Model output tokens.
    ModelOutputTokens,
    /// Embedding input tokens.
    EmbeddingTokens,
    /// Reranker calls.
    RerankCalls,
    /// Sandbox wall-clock seconds.
    SandboxSeconds,
    /// Storage, in gigabyte-months.
    StorageGbMonths,
    /// Network egress, in gigabytes.
    EgressGb,
}

/// A price for one unit of a kind, with where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceRef {
    /// Identifier of the price, for example `provider/model/2026-11`.
    pub id: String,
    /// US dollars per unit. `None` when the price is not known.
    pub usd_per_unit: Option<f64>,
}

impl PriceRef {
    /// A known price.
    pub fn known(id: impl Into<String>, usd_per_unit: f64) -> Self {
        Self {
            id: id.into(),
            usd_per_unit: Some(usd_per_unit),
        }
    }

    /// A price that has not been configured.
    pub fn unknown(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            usd_per_unit: None,
        }
    }
}

/// Who a cost is attributed to.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Attribution {
    /// Tenant identifier.
    pub tenant: String,
    /// Repository identifier, if the cost belongs to one.
    pub repo: Option<String>,
    /// Task class, for example `T2`.
    pub task_class: Option<String>,
    /// Task or request identifier.
    pub task_id: Option<String>,
}

/// One recorded cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CostRecord {
    /// What was consumed.
    pub kind: CostKind,
    /// How many units.
    pub units: f64,
    /// The price used.
    pub price: PriceRef,
    /// Who pays.
    pub attribution: Attribution,
    /// `units × price`, or `None` when the price is unknown.
    pub usd: Option<f64>,
}

/// Totals for one group.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CostTotal {
    /// Sum of known costs.
    pub usd: f64,
    /// Records whose price was unknown, so `usd` is a lower bound when this is not zero.
    pub records_with_unknown_price: u64,
    /// Units per kind.
    pub units: BTreeMap<CostKind, f64>,
}

/// How to group totals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroupBy {
    /// By tenant.
    Tenant,
    /// By repository.
    Repo,
    /// By task class.
    TaskClass,
    /// By task.
    Task,
}

/// An in-process cost ledger.
#[derive(Debug, Default)]
pub struct CostMeter {
    records: Mutex<Vec<CostRecord>>,
}

impl CostMeter {
    /// An empty meter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a cost and emits it as an event on the current span.
    pub fn record_cost(
        &self,
        kind: CostKind,
        units: f64,
        price: &PriceRef,
        attribution: &Attribution,
    ) -> CostRecord {
        let rec = CostRecord {
            kind,
            units,
            price: price.clone(),
            attribution: attribution.clone(),
            usd: price.usd_per_unit.map(|p| p * units),
        };
        let json = serde_json::to_string(&rec).unwrap_or_default();
        tracing::info!(cerag.event = "cost_recorded", cerag.payload = %json, "cost_recorded");
        // The live cost panels (micro-dollars, so a counter holds it) and the ledger (BP-27).
        if let Some(usd) = rec.usd {
            let kind = serde_json::to_value(kind)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_default();
            crate::recorder::count(
                "cost.micro_usd",
                &[
                    ("tenant", &attribution.tenant),
                    ("task_class", attribution.task_class.as_deref().unwrap_or("")),
                    ("kind", &kind),
                ],
                (usd * 1e6).round().max(0.0) as u64,
            );
        }
        if let Some(l) = crate::showback::global() {
            let ts = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            if let Err(e) = l.append(&crate::showback::Entry {
                ts,
                record: rec.clone(),
            }) {
                tracing::warn!(error = %e, "cost ledger not written");
            }
        }
        self.records
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(rec.clone());
        rec
    }

    /// All records so far.
    pub fn records(&self) -> Vec<CostRecord> {
        self.records.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Totals grouped by the chosen key. Records without that key are grouped under `""`.
    pub fn totals(&self, by: GroupBy) -> BTreeMap<String, CostTotal> {
        let mut out: BTreeMap<String, CostTotal> = BTreeMap::new();
        for r in self.records() {
            let a = &r.attribution;
            let key = match by {
                GroupBy::Tenant => a.tenant.clone(),
                GroupBy::Repo => a.repo.clone().unwrap_or_default(),
                GroupBy::TaskClass => a.task_class.clone().unwrap_or_default(),
                GroupBy::Task => a.task_id.clone().unwrap_or_default(),
            };
            let t = out.entry(key).or_default();
            match r.usd {
                Some(u) => t.usd += u,
                None => t.records_with_unknown_price += 1,
            }
            *t.units.entry(r.kind).or_default() += r.units;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr(tenant: &str, repo: &str, class: &str, task: &str) -> Attribution {
        Attribution {
            tenant: tenant.into(),
            repo: Some(repo.into()),
            task_class: Some(class.into()),
            task_id: Some(task.into()),
        }
    }

    #[test]
    fn aggregates_by_tenant_repo_class_and_task() {
        let m = CostMeter::new();
        let input = PriceRef::known("p/model/in", 3e-6);
        let output = PriceRef::known("p/model/out", 15e-6);
        m.record_cost(
            CostKind::ModelInputTokens,
            1_000_000.0,
            &input,
            &attr("acme", "pay", "T2", "a"),
        );
        m.record_cost(
            CostKind::ModelOutputTokens,
            100_000.0,
            &output,
            &attr("acme", "pay", "T2", "a"),
        );
        m.record_cost(
            CostKind::ModelInputTokens,
            500_000.0,
            &input,
            &attr("acme", "web", "T1", "b"),
        );
        m.record_cost(
            CostKind::SandboxSeconds,
            60.0,
            &PriceRef::unknown("sandbox"),
            &attr("beta", "x", "T6", "c"),
        );

        let by_tenant = m.totals(GroupBy::Tenant);
        assert!((by_tenant["acme"].usd - (3.0 + 1.5 + 1.5)).abs() < 1e-9);
        assert_eq!(by_tenant["beta"].records_with_unknown_price, 1);
        assert_eq!(by_tenant["beta"].units[&CostKind::SandboxSeconds], 60.0);
        assert!((m.totals(GroupBy::Repo)["pay"].usd - 4.5).abs() < 1e-9);
        assert!((m.totals(GroupBy::TaskClass)["T1"].usd - 1.5).abs() < 1e-9);
        assert_eq!(m.totals(GroupBy::Task).len(), 3);
    }
}
