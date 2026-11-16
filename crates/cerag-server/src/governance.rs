//! Data governance (BP-24): deletion with reports (SEC-064), retention schedules (SEC-063), and the
//! classification of stored data (SEC-060).
//!
//! **Classification.** Everything CERAG stores about a repository carries that repository's
//! classification and permission, because it is keyed by the repository and served only through it:
//! generations, segments (files, symbols, graph, lexical index, embeddings when BP-29 adds them),
//! refs and their history, observations, overlays, artefacts, mirrors and cached segments. Audit
//! records hold metadata only. The table is in `docs/access-control.md`.
//!
//! **Deletion.** Removing a repository deletes its catalogue entries, permissions and mirror at once;
//! segments that only it referenced are reclaimed by the next garbage collection (at most a day with
//! the default schedule). Removing a tenant drops its schema, deletes every object under its prefix
//! (its wrapped data key included, so any copy elsewhere becomes unreadable), and its cache.

use crate::pg::PgCatalog;
use crate::s3::S3;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// What a deletion removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeletionReport {
    /// `repository` or `tenant`.
    pub scope: String,
    /// Its name.
    pub target: String,
    /// Who asked: `system:pipeline` for host events, `admin:<name>` for the CLI.
    pub requested_by: String,
    /// Unix seconds.
    pub started_at: u64,
    /// Unix seconds.
    pub finished_at: u64,
    /// Items removed, by class.
    pub removed: BTreeMap<String, u64>,
    /// What happens later, and anything left.
    pub notes: Vec<String>,
}

impl DeletionReport {
    /// A report being built.
    pub fn start(scope: &str, target: &str, requested_by: &str) -> Self {
        Self {
            scope: scope.into(),
            target: target.into(),
            requested_by: requested_by.into(),
            started_at: now(),
            finished_at: 0,
            removed: BTreeMap::new(),
            notes: Vec::new(),
        }
    }

    /// Adds `n` removed items of a class.
    pub fn count(&mut self, class: &str, n: u64) {
        *self.removed.entry(class.to_string()).or_default() += n;
    }

    /// Adds a note.
    pub fn note(&mut self, s: &str) {
        self.notes.push(s.to_string());
    }

    /// Stamps the end.
    pub fn finish(mut self) -> Self {
        self.finished_at = now();
        self
    }
}

/// Bytes under a directory (0 when missing).
pub fn dir_bytes(p: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else {
        return std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_bytes(&e.path()),
            _ => e.metadata().map(|m| m.len()).unwrap_or(0),
        })
        .sum()
}

/// Deletes a tenant: every object under `tenants/<tenant>/` (segments and the wrapped data key), the
/// cache directory, the mirrors directory, and the catalogue schema (its audit log included: export
/// it first). The catalogue handle is unusable afterwards.
pub fn delete_tenant(
    catalog: &PgCatalog,
    s3: Option<&S3>,
    tenant: &str,
    dirs: &[&Path],
    requested_by: &str,
) -> Result<DeletionReport, String> {
    let mut report = DeletionReport::start("tenant", tenant, requested_by);
    if let Some(s3) = s3 {
        let prefix = format!("tenants/{tenant}/");
        let objects = s3.list(&prefix).map_err(|e| e.to_string())?;
        let mut keys = 0;
        for (key, _) in &objects {
            s3.delete(key).map_err(|e| e.to_string())?;
            if key.contains("/keys/") {
                keys += 1;
            }
        }
        report.count("objects", objects.len() as u64);
        report.count("wrapped_keys", keys);
        if !s3.list(&prefix).map_err(|e| e.to_string())?.is_empty() {
            report.note("objects remained under the tenant prefix after deletion; run again");
        }
    }
    for d in dirs {
        let bytes = dir_bytes(d);
        match std::fs::remove_dir_all(d) {
            Ok(()) => report.count("local_bytes", bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("removing {}: {e}", d.display())),
        }
    }
    for (table, n) in catalog.purge().map_err(|e| e.to_string())? {
        report.count(&format!("rows.{table}"), n);
    }
    report.note("the tenant's schema was dropped; its audit log went with it unless exported first");
    Ok(report.finish())
}

/// Retention schedules (SEC-063), in days; `0` keeps forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Retention {
    /// Ref observations (what the host reported).
    #[serde(default = "d30")]
    pub observations_days: u64,
    /// Ref history (rollback targets); the newest entry of each ref is always kept.
    #[serde(default = "d365")]
    pub ref_history_days: u64,
    /// Pull-request overlays not updated for this long (their pull request is stale).
    #[serde(default = "d30")]
    pub overlay_idle_days: u64,
    /// Closed or merged pull requests and issues.
    #[serde(default)]
    pub closed_artefact_days: u64,
}

fn d30() -> u64 {
    30
}
fn d365() -> u64 {
    365
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            observations_days: 30,
            ref_history_days: 365,
            overlay_idle_days: 30,
            closed_artefact_days: 0,
        }
    }
}

/// Applies retention to a tenant's catalogue at `now`. Generations follow the garbage collector's own
/// schedule (`[gc] keep` and `grace_secs`); logs and traces follow the log pipeline's. Returns rows
/// removed per class.
pub fn apply_retention(
    catalog: &PgCatalog,
    r: &Retention,
    now: u64,
) -> Result<BTreeMap<String, u64>, String> {
    let cutoff = |days: u64| (days > 0).then(|| now.saturating_sub(days * 86_400) as i64);
    catalog
        .retention(
            cutoff(r.observations_days),
            cutoff(r.ref_history_days),
            cutoff(r.overlay_idle_days),
            cutoff(r.closed_artefact_days),
        )
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_count_and_stamp() {
        let mut r = DeletionReport::start("repository", "github.com/acme/a", "admin:ops");
        r.count("refs", 2);
        r.count("refs", 1);
        r.note("later");
        let r = r.finish();
        assert_eq!(r.removed["refs"], 3);
        assert!(r.finished_at >= r.started_at);
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/f"), [0u8; 10]).unwrap();
        std::fs::write(dir.path().join("g"), [0u8; 5]).unwrap();
        assert_eq!(dir_bytes(dir.path()), 15);
        assert_eq!(dir_bytes(&dir.path().join("none")), 0);
    }
}
