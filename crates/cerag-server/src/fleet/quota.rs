//! Fairness (BP-26, INC-083): quotas per tenant and per user, and concurrency caps for runs.
//!
//! Queries draw from two token buckets, the user's and the tenant's, so one user cannot take a whole
//! tenant's share and one tenant cannot take a node's. Indexing draws from the tenant's indexing bucket.
//! Agent runs hold a slot from their tenant's cap for as long as they run (NFR-021: 100 by default).

use cerag_authz::limit::Buckets;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// `[fleet.quotas]`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct QuotaConfig {
    /// Queries per minute for a whole tenant.
    pub tenant_queries_per_min: u32,
    /// Queries per minute for one user.
    pub user_queries_per_min: u32,
    /// Index work items per minute for a tenant.
    pub tenant_index_per_min: u32,
    /// Agent runs at once per tenant.
    pub runs_per_tenant: usize,
}

impl Default for QuotaConfig {
    fn default() -> Self {
        Self {
            tenant_queries_per_min: 60_000,
            user_queries_per_min: 1_200,
            tenant_index_per_min: 6_000,
            runs_per_tenant: 100,
        }
    }
}

/// A refusal: which quota, and when to try again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    /// `tenant queries`, `user queries`, `tenant indexing` or `runs`.
    pub what: &'static str,
    /// When a retry may succeed.
    pub retry_after: Duration,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "quota exceeded ({}); retry after {} ms",
            self.what,
            self.retry_after.as_millis()
        )
    }
}

/// Quotas for every tenant on a node or front.
#[derive(Debug)]
pub struct Quotas {
    /// Limits.
    pub config: QuotaConfig,
    buckets: Buckets,
    runs: Mutex<HashMap<String, usize>>,
}

impl Quotas {
    /// Quotas with these limits.
    pub fn new(config: QuotaConfig) -> Self {
        Self {
            config,
            buckets: Buckets::default(),
            runs: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one query for `user` of `tenant`.
    pub fn query(&self, tenant: &str, user: &str) -> Result<(), Refused> {
        if !user.is_empty() {
            self.buckets
                .take(&format!("q\0{tenant}\0{user}"), self.config.user_queries_per_min)
                .map_err(|d| Refused {
                    what: "user queries",
                    retry_after: d,
                })?;
        }
        self.buckets
            .take(&format!("q\0{tenant}"), self.config.tenant_queries_per_min)
            .map_err(|d| Refused {
                what: "tenant queries",
                retry_after: d,
            })
    }

    /// Takes one unit of index work for `tenant`.
    pub fn index(&self, tenant: &str) -> Result<(), Refused> {
        self.buckets
            .take(&format!("i\0{tenant}"), self.config.tenant_index_per_min)
            .map_err(|d| Refused {
                what: "tenant indexing",
                retry_after: d,
            })
    }

    /// Starts a run for `tenant`, holding a slot until the returned guard drops.
    pub fn start_run(self: &Arc<Self>, tenant: &str) -> Result<RunSlot, Refused> {
        let mut m = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        let n = m.entry(tenant.to_string()).or_insert(0);
        if *n >= self.config.runs_per_tenant {
            return Err(Refused {
                what: "runs",
                retry_after: Duration::from_secs(5),
            });
        }
        *n += 1;
        Ok(RunSlot {
            quotas: self.clone(),
            tenant: tenant.to_string(),
        })
    }

    /// Runs in progress for a tenant.
    pub fn runs(&self, tenant: &str) -> usize {
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(tenant)
            .copied()
            .unwrap_or(0)
    }
}

/// A run's slot; released on drop.
#[derive(Debug)]
pub struct RunSlot {
    quotas: Arc<Quotas>,
    tenant: String,
}

impl Drop for RunSlot {
    fn drop(&mut self) {
        let mut m = self.quotas.runs.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(n) = m.get_mut(&self.tenant) {
            *n = n.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_user_cannot_take_the_tenants_share() {
        let q = Quotas::new(QuotaConfig {
            tenant_queries_per_min: 100,
            user_queries_per_min: 10,
            ..Default::default()
        });
        for _ in 0..10 {
            q.query("acme", "alice").unwrap();
        }
        let e = q.query("acme", "alice").unwrap_err();
        assert_eq!(e.what, "user queries");
        assert!(e.retry_after > Duration::ZERO);
        // Others in the tenant still get through, until the tenant's bucket is empty.
        let mut ok = 0;
        for i in 0..200 {
            if q.query("acme", &format!("u{i}")).is_ok() {
                ok += 1;
            }
        }
        assert_eq!(ok, 90);
        assert_eq!(q.query("acme", "bob").unwrap_err().what, "tenant queries");
        // Another tenant is unaffected.
        q.query("globex", "alice").unwrap();
    }

    #[test]
    fn runs_are_capped_and_slots_released() {
        let q = Arc::new(Quotas::new(QuotaConfig {
            runs_per_tenant: 2,
            ..Default::default()
        }));
        let a = q.start_run("acme").unwrap();
        let _b = q.start_run("acme").unwrap();
        assert_eq!(q.start_run("acme").unwrap_err().what, "runs");
        q.start_run("globex").unwrap();
        drop(a);
        assert_eq!(q.runs("acme"), 1);
        q.start_run("acme").unwrap();
    }
}
