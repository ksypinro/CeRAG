//! Per-query explanation records, kept for a configurable period (BP-27, NFR-043).
//!
//! The flight recorder (BP-57) writes decision records (route, candidates, fused ranking, page, cap)
//! into a run bundle when asked. A server keeps them too: with `CERAG_EXPLAIN_DIR` set, every decision
//! record, and every federated query's plan and outcome, is appended to
//! `<dir>/<YYYY-MM-DD>.jsonl` (UTC). Files older than `CERAG_EXPLAIN_DAYS` (30 by default) are deleted
//! as new days begin. `cerag observe explain TRACE_ID` finds a query's records.
//!
//! The records hold queries and paths, so the directory is part of the trace store: it is created
//! readable by its owner only, and it follows the data-governance policy (`docs/telemetry.md`).

use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// The civil date (UTC) of a Unix time, `YYYY-MM-DD`.
pub fn date(unix_secs: u64) -> String {
    // Howard Hinnant's days-to-civil algorithm.
    let z = (unix_secs / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// A directory of daily record files with a retention period.
#[derive(Debug)]
pub struct ExplainStore {
    dir: PathBuf,
    retention_days: u64,
    state: Mutex<Option<String>>,
}

impl ExplainStore {
    /// A store in `dir`, keeping `retention_days` days.
    pub fn new(dir: impl Into<PathBuf>, retention_days: u64) -> Self {
        Self {
            dir: dir.into(),
            retention_days: retention_days.max(1),
            state: Mutex::new(None),
        }
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Appends one record, dated `unix_secs`. A new day prunes expired files first.
    pub fn append(&self, unix_secs: u64, record: &Value) -> std::io::Result<()> {
        let day = date(unix_secs);
        let mut last = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if last.as_deref() != Some(day.as_str()) {
            create_private(&self.dir)?;
            self.prune(unix_secs)?;
            *last = Some(day.clone());
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(format!("{day}.jsonl")))?;
        f.write_all(format!("{record}\n").as_bytes())
    }

    /// Deletes the files of days older than the retention period; returns how many.
    pub fn prune(&self, now_secs: u64) -> std::io::Result<usize> {
        let oldest = date(now_secs.saturating_sub((self.retention_days - 1) * 86_400));
        let mut n = 0;
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if let Some(day) = name.strip_suffix(".jsonl")
                && day.len() == 10
                && day < oldest.as_str()
            {
                std::fs::remove_file(e.path())?;
                n += 1;
            }
        }
        Ok(n)
    }

    /// Every record with this trace ID, oldest first.
    pub fn find(&self, trace_id: &str) -> std::io::Result<Vec<Value>> {
        let mut files: Vec<PathBuf> = std::fs::read_dir(&self.dir)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .collect();
        files.sort();
        let mut out = Vec::new();
        for p in files {
            for line in std::io::BufReader::new(std::fs::File::open(p)?).lines() {
                let line = line?;
                if !line.contains(trace_id) {
                    continue;
                }
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && v["trace_id"].as_str() == Some(trace_id)
                {
                    out.push(v);
                }
            }
        }
        Ok(out)
    }
}

fn create_private(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// The process's store, from `CERAG_EXPLAIN_DIR` and `CERAG_EXPLAIN_DAYS`; `None` when unset.
pub fn global() -> Option<&'static ExplainStore> {
    static GLOBAL: OnceLock<Option<ExplainStore>> = OnceLock::new();
    GLOBAL
        .get_or_init(|| {
            let dir = std::env::var_os("CERAG_EXPLAIN_DIR").filter(|d| !d.is_empty())?;
            let days = std::env::var("CERAG_EXPLAIN_DAYS")
                .ok()
                .and_then(|d| d.parse().ok())
                .unwrap_or(30);
            Some(ExplainStore::new(PathBuf::from(dir), days))
        })
        .as_ref()
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Keeps a record in the process's store, when there is one. Failures are logged, never raised.
pub fn keep(record: &Value) {
    if let Some(s) = global()
        && let Err(e) = s.append(now(), record)
    {
        tracing::warn!(error = %e, "explanation record not kept");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dates_are_utc_civil_dates() {
        assert_eq!(date(0), "1970-01-01");
        assert_eq!(date(951_782_400), "2000-02-29");
        assert_eq!(date(1_795_000_000), "2026-11-18");
    }

    #[test]
    fn records_are_kept_found_and_expire() {
        let dir = tempfile::tempdir().unwrap();
        let s = ExplainStore::new(dir.path().join("explain"), 3);
        let day = 86_400;
        let t0 = 1_795_000_000;
        s.append(t0, &json!({"trace_id": "a", "kind": "route"})).unwrap();
        s.append(t0 + 10, &json!({"trace_id": "b", "kind": "route"}))
            .unwrap();
        s.append(t0 + day, &json!({"trace_id": "a", "kind": "page"}))
            .unwrap();
        let a = s.find("a").unwrap();
        assert_eq!(
            a.iter().map(|r| r["kind"].as_str().unwrap()).collect::<Vec<_>>(),
            ["route", "page"]
        );
        // Three days later the first day's file is gone.
        s.append(t0 + 3 * day, &json!({"trace_id": "c"})).unwrap();
        assert_eq!(s.find("a").unwrap().len(), 1);
        assert!(s.find("b").unwrap().is_empty());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(s.dir()).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
    }
}
