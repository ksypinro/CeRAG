//! The audit log (SEC-070 to SEC-072): append-only and hash-chained.
//!
//! Each record names who (an identity, a service, the pipeline), on whose behalf (client and run ID),
//! what (tool call, permission change, deletion, break-glass), on which repository, and the outcome.
//! Records carry metadata only: tool names, argument *names*, result counts, never query text or
//! repository content.
//!
//! Each record's `hash` is BLAKE3 over the previous record's hash and the record's canonical JSON, so
//! changing, removing or reordering any record breaks every hash after it ([`verify`]). The head hash
//! can be exported and anchored elsewhere. The log is exported as JSON Lines for a security monitoring
//! system (SEC-071).

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The hash before the first record.
pub const GENESIS: &str = "0000000000000000000000000000000000000000000000000000000000000000";

/// What happened, before it is chained.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Event {
    /// Who: `user:<issuer>#<subject>`, `service:…`, `operator:…`, `system:pipeline`, `admin:<name>`.
    pub actor: String,
    /// The OAuth client acting for the actor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    /// The run or request it belongs to (SEC-072).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    /// `tool.call`, `access.denied`, `acl.sync`, `repo.delete`, `tenant.delete`, `breakglass.grant`,
    /// `breakglass.use`, `admin.*`.
    pub action: String,
    /// The repository concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// `ok`, `denied` or `error`.
    pub outcome: String,
    /// Metadata.
    #[serde(default)]
    pub detail: Value,
}

/// A chained record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    /// Position, from 1.
    pub seq: u64,
    /// Unix milliseconds.
    pub at_ms: u64,
    /// Tenant.
    pub tenant: String,
    /// The event.
    #[serde(flatten)]
    pub event: Event,
    /// The previous record's hash.
    pub prev: String,
    /// This record's hash.
    pub hash: String,
}

/// JSON with object keys sorted at every level, so hashes do not depend on map order.
pub fn canonical(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let inner: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical(&m[k])))
                .collect();
            format!("{{{}}}", inner.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(canonical).collect::<Vec<_>>().join(",")),
        v => v.to_string(),
    }
}

/// The hash of a record: over `prev` and everything but `hash`.
pub fn hash_of(r: &Record) -> String {
    let mut v = serde_json::to_value(r).unwrap_or(Value::Null);
    if let Value::Object(m) = &mut v {
        m.remove("hash");
    }
    let mut h = blake3::Hasher::new();
    h.update(r.prev.as_bytes());
    h.update(b"\n");
    h.update(canonical(&v).as_bytes());
    h.finalize().to_hex().to_string()
}

/// Builds the next record after `prev`.
pub fn chain(prev: Option<&Record>, tenant: &str, at_ms: u64, event: Event) -> Record {
    let mut r = Record {
        seq: prev.map_or(1, |p| p.seq + 1),
        at_ms,
        tenant: tenant.to_string(),
        event,
        prev: prev.map_or_else(|| GENESIS.to_string(), |p| p.hash.clone()),
        hash: String::new(),
    };
    r.hash = hash_of(&r);
    r
}

/// Where the chain breaks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Broken {
    /// The first record that does not verify.
    pub seq: u64,
    /// Why.
    pub reason: String,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "audit chain broken at record {}: {}", self.seq, self.reason)
    }
}

/// Verifies a contiguous run of records. `before` is the hash preceding the first (the genesis hash
/// for a full log, or an anchored head).
pub fn verify(records: &[Record], before: &str) -> Result<(), Broken> {
    let mut prev = before.to_string();
    let first = records.first().map_or(1, |r| r.seq);
    for (seq, r) in (first..).zip(records) {
        if r.seq != seq {
            return Err(Broken {
                seq: r.seq,
                reason: format!("expected record {seq}"),
            });
        }
        if r.prev != prev {
            return Err(Broken {
                seq: r.seq,
                reason: "does not follow the previous record".into(),
            });
        }
        if hash_of(r) != r.hash {
            return Err(Broken {
                seq: r.seq,
                reason: "its content does not match its hash".into(),
            });
        }
        prev = r.hash.clone();
    }
    Ok(())
}

/// An append-only audit log.
pub trait AuditLog: Send + Sync {
    /// Appends an event; returns its record.
    fn append(&self, event: Event) -> Result<Record, String>;
    /// Records with `seq > after`, at most `limit`.
    fn read(&self, after: u64, limit: usize) -> Result<Vec<Record>, String>;
}

/// Unix milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A log in memory (tests, local runs).
#[derive(Debug, Default)]
pub struct MemoryAudit {
    tenant: String,
    records: Mutex<Vec<Record>>,
}

impl MemoryAudit {
    /// An empty log for `tenant`.
    pub fn new(tenant: &str) -> Self {
        Self {
            tenant: tenant.into(),
            records: Mutex::new(Vec::new()),
        }
    }

    /// Every record.
    pub fn all(&self) -> Vec<Record> {
        self.records.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl AuditLog for MemoryAudit {
    fn append(&self, event: Event) -> Result<Record, String> {
        let mut v = self.records.lock().unwrap_or_else(|e| e.into_inner());
        let r = chain(v.last(), &self.tenant, now_ms(), event);
        v.push(r.clone());
        Ok(r)
    }
    fn read(&self, after: u64, limit: usize) -> Result<Vec<Record>, String> {
        Ok(self
            .all()
            .into_iter()
            .filter(|r| r.seq > after)
            .take(limit)
            .collect())
    }
}

/// A log in a JSON Lines file, appended and synced per record. Opening verifies the whole chain and
/// refuses a broken one.
#[derive(Debug)]
pub struct FileAudit {
    path: PathBuf,
    tenant: String,
    last: Mutex<Option<Record>>,
}

/// Reads every record of a JSON Lines log.
pub fn read_file(path: &Path) -> Result<Vec<Record>, String> {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut out = Vec::new();
    for (i, line) in std::io::BufReader::new(f).lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        out.push(serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", i + 1))?);
    }
    Ok(out)
}

impl FileAudit {
    /// Opens (or creates) the log at `path`, verifying it.
    pub fn open(path: &Path, tenant: &str) -> Result<Self, String> {
        let records = read_file(path)?;
        verify(&records, GENESIS).map_err(|e| e.to_string())?;
        Ok(Self {
            path: path.to_path_buf(),
            tenant: tenant.into(),
            last: Mutex::new(records.last().cloned()),
        })
    }
}

impl AuditLog for FileAudit {
    fn append(&self, event: Event) -> Result<Record, String> {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        let r = chain(last.as_ref(), &self.tenant, now_ms(), event);
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| e.to_string())?;
        let mut line = serde_json::to_string(&r).map_err(|e| e.to_string())?;
        line.push('\n');
        f.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
        f.sync_data().map_err(|e| e.to_string())?;
        *last = Some(r.clone());
        Ok(r)
    }
    fn read(&self, after: u64, limit: usize) -> Result<Vec<Record>, String> {
        Ok(read_file(&self.path)?
            .into_iter()
            .filter(|r| r.seq > after)
            .take(limit)
            .collect())
    }
}

/// A log that records nothing (local mode).
#[derive(Debug, Default)]
pub struct NoAudit;

impl AuditLog for NoAudit {
    fn append(&self, event: Event) -> Result<Record, String> {
        Ok(chain(None, "", now_ms(), event))
    }
    fn read(&self, _after: u64, _limit: usize) -> Result<Vec<Record>, String> {
        Ok(Vec::new())
    }
}

/// Appends, and raises an alert if the log cannot be written: an unaudited action must be visible.
pub fn record(log: &dyn AuditLog, event: Event) {
    if let Err(e) = log.append(event) {
        tracing::error!(target: "cerag::alerts", kind = "audit", error = %e, "audit record not written");
    }
}

/// The contract every [`AuditLog`] meets.
pub mod conformance {
    use super::*;

    /// Appends chain, read pages, and the chain verifies.
    pub fn appends_chain(log: &dyn AuditLog) {
        let start = log.read(0, usize::MAX).unwrap().len() as u64;
        for i in 0..5 {
            log.append(Event {
                actor: "user:https://idp.test#u1".into(),
                action: "tool.call".into(),
                target: Some("github.com/acme/a".into()),
                outcome: "ok".into(),
                detail: serde_json::json!({"tool": "search", "i": i, "args": ["query"]}),
                ..Default::default()
            })
            .unwrap();
        }
        let all = log.read(0, usize::MAX).unwrap();
        assert_eq!(all.len() as u64, start + 5);
        verify(&all, GENESIS).unwrap();
        let page = log.read(start + 2, 2).unwrap();
        assert_eq!(
            page.iter().map(|r| r.seq).collect::<Vec<_>>(),
            [start + 3, start + 4]
        );
        verify(&page, &all[(start + 1) as usize].hash).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tampering_breaks_the_chain() {
        let log = MemoryAudit::new("t");
        conformance::appends_chain(&log);
        let mut all = log.all();
        let original = all.clone();
        all[2].event.outcome = "denied".into();
        assert_eq!(verify(&all, GENESIS).unwrap_err().seq, 3);
        let mut dropped = original.clone();
        dropped.remove(1);
        assert_eq!(verify(&dropped, GENESIS).unwrap_err().seq, 3);
        let mut swapped = original.clone();
        swapped.swap(1, 2);
        assert!(verify(&swapped, GENESIS).is_err());
        // Key order inside details does not matter.
        assert_eq!(
            canonical(&json!({"b": 1, "a": {"d": 2, "c": [3]}})),
            r#"{"a":{"c":[3],"d":2},"b":1}"#
        );
    }

    #[test]
    fn file_log_continues_and_refuses_a_tampered_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("audit.jsonl");
        conformance::appends_chain(&FileAudit::open(&p, "t").unwrap());
        let again = FileAudit::open(&p, "t").unwrap();
        conformance::appends_chain(&again);
        assert_eq!(read_file(&p).unwrap().len(), 10);
        let text = std::fs::read_to_string(&p).unwrap();
        std::fs::write(&p, text.replacen("\"ok\"", "\"denied\"", 1)).unwrap();
        assert!(FileAudit::open(&p, "t").is_err());
    }
}
