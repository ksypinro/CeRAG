//! The opt-in capture shim (BP-33: REL-002, D13 / ADR 0008).
//!
//! For a repository whose owner has consented (`cerag capture enable`), the engine records each tool
//! call: the tool, its arguments with secrets redacted, and the paths it returned (never content). An
//! agent's hooks record, through `cerag capture event`, the files the session then opened or edited, and
//! queries made with other tools (grep, a file search) with the paths they returned. Shadow replay
//! (`cerag shadow replay`) compares CERAG's answers with those files and with the other tools' results.
//!
//! **Consent and retention (D13).** Nothing is recorded without a consent record for the repository.
//! Sessions older than the consent's retention (30 days unless set; decided 2026-11-19 pending the
//! privacy review) are deleted on every write and by `cerag capture purge`; `cerag capture disable`
//! deletes the consent and every session. Captures live under `$CERAG_HOME/capture/<repository key>/`,
//! directories 0700 and files 0600, and never leave this machine.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Default retention in days.
pub const RETENTION_DAYS: u32 = 30;
/// Result paths kept per recorded query.
pub const RESULTS_KEPT: usize = 20;

/// A repository's consent record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Consent {
    /// Repository name, as the engine names it (`local:/path`).
    pub repo: String,
    /// Who consented.
    pub by: String,
    /// When (Unix seconds).
    pub at: u64,
    /// Days a session is kept.
    pub retention_days: u32,
}

/// One captured event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    /// Unix milliseconds.
    pub at_ms: u64,
    /// `query`, `open` or `edit`.
    pub kind: String,
    /// The tool, for a query: a CERAG tool, or another (`grep`, `glob`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Whether the query went to CERAG.
    #[serde(default)]
    pub cerag: bool,
    /// The query's arguments (CERAG) or text (other tools), secrets redacted.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub args: Value,
    /// Paths the query returned, in order (at most [`RESULTS_KEPT`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub results: Vec<String>,
    /// The file opened or edited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// The capture store under a CERAG home.
#[derive(Debug, Clone)]
pub struct Capture {
    root: PathBuf,
}

fn now() -> Duration {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default()
}

fn private_dir(p: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(p)
}

/// Redacts every string in a JSON value (secrets become markers); a string that cannot be scanned is
/// dropped.
pub fn redact(v: &Value) -> Value {
    match v {
        Value::String(s) => cerag_models::gateway::redact(s).map_or(Value::Null, Value::String),
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        Value::Object(o) => Value::Object(o.iter().map(|(k, v)| (k.clone(), redact(v))).collect()),
        other => other.clone(),
    }
}

impl Capture {
    /// The store at `root` (`$CERAG_HOME/capture`).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The store under `$CERAG_HOME` (default `~/.cerag`).
    pub fn from_env() -> Self {
        let home = std::env::var_os("CERAG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cerag")))
            .unwrap_or_else(|| PathBuf::from(".cerag"));
        Self::new(home.join("capture"))
    }

    /// A repository's directory.
    pub fn dir(&self, repo: &str) -> PathBuf {
        self.root.join(&blake3::hash(repo.as_bytes()).to_hex()[..24])
    }

    /// The consent record, if the repository has one.
    pub fn consent(&self, repo: &str) -> Option<Consent> {
        let text = std::fs::read_to_string(self.dir(repo).join("consent.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Records consent.
    pub fn enable(&self, repo: &str, by: &str, retention_days: u32) -> std::io::Result<Consent> {
        let dir = self.dir(repo);
        private_dir(&dir)?;
        let c = Consent {
            repo: repo.to_string(),
            by: by.to_string(),
            at: now().as_secs(),
            retention_days: retention_days.max(1),
        };
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(dir.join("consent.json"))?;
        f.write_all(serde_json::to_string_pretty(&c).unwrap_or_default().as_bytes())?;
        Ok(c)
    }

    /// Withdraws consent and deletes every session of the repository.
    pub fn disable(&self, repo: &str) -> std::io::Result<()> {
        let dir = self.dir(repo);
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        Ok(())
    }

    /// Sessions of a repository, oldest first.
    pub fn sessions(&self, repo: &str) -> Vec<PathBuf> {
        let mut out: Vec<(SystemTime, PathBuf)> = std::fs::read_dir(self.dir(repo))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl"))
            .filter_map(|p| Some((std::fs::metadata(&p).ok()?.modified().ok()?, p)))
            .collect();
        out.sort();
        out.into_iter().map(|(_, p)| p).collect()
    }

    /// Deletes a repository's sessions last written more than its retention ago; returns how many.
    pub fn purge(&self, repo: &str) -> usize {
        let Some(c) = self.consent(repo) else { return 0 };
        let limit = Duration::from_secs(u64::from(c.retention_days) * 86_400);
        let mut n = 0;
        for p in self.sessions(repo) {
            let old = std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > limit);
            if old && std::fs::remove_file(&p).is_ok() {
                n += 1;
            }
        }
        n
    }

    /// The session an event belongs to: `CERAG_CAPTURE_SESSION`, else the repository's session written
    /// in the last 30 minutes, else a new one named by the time and process.
    pub fn session(&self, repo: &str) -> String {
        if let Ok(s) = std::env::var("CERAG_CAPTURE_SESSION")
            && !s.is_empty()
        {
            return s
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
        }
        if let Some(p) = self.sessions(repo).pop()
            && std::fs::metadata(&p)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age < Duration::from_secs(1800))
            && let Some(stem) = p.file_stem().and_then(|s| s.to_str())
        {
            return stem.to_string();
        }
        format!("s{}-{}", now().as_secs(), std::process::id())
    }

    /// Appends an event to a session, when the repository has consented. Purges expired sessions first.
    pub fn record(&self, repo: &str, session: Option<&str>, event: &Event) -> std::io::Result<bool> {
        if self.consent(repo).is_none() {
            return Ok(false);
        }
        self.purge(repo);
        let dir = self.dir(repo);
        private_dir(&dir)?;
        let s = session.map_or_else(|| self.session(repo), str::to_string);
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(dir.join(format!("{s}.jsonl")))?;
        writeln!(f, "{}", serde_json::to_string(event).unwrap_or_default())?;
        Ok(true)
    }

    /// A tool call through the engine: recorded when the repository has consented.
    pub fn tool_call(&self, repo: &str, tool: &str, args: &Value, results: &[String]) {
        if self.consent(repo).is_none() {
            return;
        }
        let event = Event {
            at_ms: now().as_millis() as u64,
            kind: "query".into(),
            tool: Some(tool.to_string()),
            cerag: true,
            args: redact(args),
            results: results.iter().take(RESULTS_KEPT).cloned().collect(),
            path: None,
        };
        if let Err(e) = self.record(repo, None, &event) {
            tracing::warn!(error = %e, "capture: the event was not recorded");
        }
        // An `open` is also a file the session looked at.
        if tool == "open"
            && let Some(p) = results.first()
        {
            let e = Event {
                at_ms: now().as_millis() as u64,
                kind: "open".into(),
                path: Some(p.clone()),
                tool: None,
                cerag: true,
                args: Value::Null,
                results: Vec::new(),
            };
            let _ = self.record(repo, None, &e);
        }
    }

    /// Reads a session's events.
    pub fn read(path: &Path) -> Vec<Event> {
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nothing_is_recorded_without_consent_and_secrets_are_redacted() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Capture::new(tmp.path());
        let repo = "local:/r";
        c.tool_call(repo, "search", &json!({"query": "x"}), &["a.rs".into()]);
        assert!(c.sessions(repo).is_empty(), "no consent, no capture");
        c.enable(repo, "dev", RETENTION_DAYS).unwrap();
        c.tool_call(
            repo,
            "search",
            &json!({"query": "key AKIAIOSFODNN7EXAMPLE here"}),
            &["a.rs".into()],
        );
        c.tool_call(repo, "open", &json!({"target": "a.rs"}), &["a.rs".into()]);
        let s = c.sessions(repo);
        assert_eq!(s.len(), 1);
        let text = std::fs::read_to_string(&s[0]).unwrap();
        assert!(!text.contains("AKIAIOSFODNN7EXAMPLE"), "{text}");
        let events = Capture::read(&s[0]);
        assert_eq!(events.len(), 3, "two queries and the open");
        assert_eq!(events[2].kind, "open");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&s[0]).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(c.dir(repo)).unwrap().permissions().mode() & 0o777,
            0o700
        );
        // Withdrawing consent deletes everything.
        c.disable(repo).unwrap();
        assert!(!c.dir(repo).exists());
    }

    #[test]
    fn sessions_past_retention_are_purged() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Capture::new(tmp.path());
        let repo = "local:/r";
        c.enable(repo, "dev", 1).unwrap();
        c.record(
            repo,
            Some("old"),
            &Event {
                at_ms: 0,
                kind: "edit".into(),
                tool: None,
                cerag: false,
                args: Value::Null,
                results: Vec::new(),
                path: Some("a.rs".into()),
            },
        )
        .unwrap();
        let old = c.dir(repo).join("old.jsonl");
        let two_days = SystemTime::now() - Duration::from_secs(2 * 86_400);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(two_days)
            .unwrap();
        assert_eq!(c.purge(repo), 1);
        assert!(!old.exists());
    }
}
