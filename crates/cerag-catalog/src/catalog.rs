//! The catalogue: generations, ref pointers and their history in SQLite (INC-060, INC-061).
//!
//! Generations are immutable rows. A ref is a pointer to one generation with a version number; moving it
//! is a compare-and-swap on that version, so two writers cannot both win. Every move is appended to the
//! ref's history, which is what rollback and garbage collection read. Publishing a generation and moving
//! its ref happen in one transaction: a crash leaves either the old state or the new one.

use crate::generation::GenerationRecord;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const SCHEMA_VERSION: i64 = 5;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS generation (
    id          TEXT PRIMARY KEY,
    repo        TEXT NOT NULL,
    commit_id   TEXT NOT NULL,
    record      TEXT NOT NULL,
    created_at  INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS generation_repo_commit ON generation(repo, commit_id);
CREATE TABLE IF NOT EXISTS ref_pointer (
    repo        TEXT NOT NULL,
    ref_name    TEXT NOT NULL,
    generation  TEXT NOT NULL REFERENCES generation(id),
    version     INTEGER NOT NULL,
    PRIMARY KEY (repo, ref_name)
);
CREATE TABLE IF NOT EXISTS ref_history (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    repo        TEXT NOT NULL,
    ref_name    TEXT NOT NULL,
    from_gen    TEXT,
    to_gen      TEXT NOT NULL,
    reason      TEXT NOT NULL,
    at          INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS ref_history_ref ON ref_history(repo, ref_name, seq);
CREATE TABLE IF NOT EXISTS ref_observation (
    seq         INTEGER PRIMARY KEY AUTOINCREMENT,
    repo        TEXT NOT NULL,
    ref_name    TEXT NOT NULL,
    commit_id   TEXT NOT NULL,
    at          INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS gc_root (
    generation  TEXT PRIMARY KEY,
    reason      TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ref_observation_ref ON ref_observation(repo, ref_name, seq);
CREATE TABLE IF NOT EXISTS artefact (
    repo        TEXT NOT NULL,
    kind        TEXT NOT NULL,
    number      INTEGER NOT NULL,
    updated_at  INTEGER NOT NULL,
    doc         TEXT NOT NULL,
    PRIMARY KEY (repo, kind, number)
);
CREATE TABLE IF NOT EXISTS repo_meta (
    repo        TEXT NOT NULL,
    key         TEXT NOT NULL,
    value       TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (repo, key)
);
CREATE TABLE IF NOT EXISTS package (
    ecosystem   TEXT NOT NULL,
    name        TEXT NOT NULL,
    version     TEXT NOT NULL,
    repo        TEXT NOT NULL,
    source      TEXT NOT NULL,
    commit_id   TEXT NOT NULL,
    generation  TEXT,
    root        TEXT NOT NULL,
    updated_at  INTEGER NOT NULL,
    PRIMARY KEY (ecosystem, name, version, repo, source)
);
CREATE INDEX IF NOT EXISTS package_repo ON package(repo, source);
CREATE TABLE IF NOT EXISTS ci_job (
    repo        TEXT NOT NULL,
    commit_id   TEXT NOT NULL,
    run         TEXT NOT NULL,
    id          TEXT NOT NULL,
    name        TEXT NOT NULL,
    status      TEXT NOT NULL,
    started_at  INTEGER NOT NULL,
    job         TEXT NOT NULL,
    reports     TEXT NOT NULL,
    PRIMARY KEY (repo, run, id)
);
CREATE INDEX IF NOT EXISTS ci_job_commit ON ci_job(repo, commit_id, started_at);
CREATE TABLE IF NOT EXISTS ci_test (
    repo        TEXT NOT NULL,
    run         TEXT NOT NULL,
    id          TEXT NOT NULL,
    ordinal     INTEGER NOT NULL,
    class       TEXT NOT NULL,
    name        TEXT NOT NULL,
    path        TEXT,
    status      TEXT NOT NULL,
    duration_ms INTEGER,
    PRIMARY KEY (repo, run, id, ordinal),
    FOREIGN KEY (repo, run, id) REFERENCES ci_job(repo, run, id)
);
CREATE INDEX IF NOT EXISTS ci_test_name ON ci_test(repo, name);
CREATE VIRTUAL TABLE IF NOT EXISTS artefact_fts USING fts5(
    repo UNINDEXED, kind UNINDEXED, number UNINDEXED, title, body, tokenize = 'unicode61'
);
";

/// Catalogue errors.
#[derive(Debug)]
pub enum CatalogError {
    /// SQLite failed.
    Sql(rusqlite::Error),
    /// A compare-and-swap lost: the ref was at `actual`, not `expected`.
    Conflict {
        /// The ref.
        ref_name: String,
        /// The version the caller expected (`None`: the ref should not exist).
        expected: Option<i64>,
        /// The version found.
        actual: Option<i64>,
    },
    /// No such generation or ref.
    NotFound(String),
    /// A stored record failed its checksum, or the database is from a newer CERAG.
    Corrupt(String),
    /// An injected failure (tests).
    Injected(String),
    /// Another backend failed (Postgres, BP-22).
    Backend(String),
}

impl std::fmt::Display for CatalogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CatalogError::Sql(e) => write!(f, "catalogue: {e}"),
            CatalogError::Conflict {
                ref_name,
                expected,
                actual,
            } => {
                write!(
                    f,
                    "ref `{ref_name}` moved concurrently (expected version {expected:?}, found {actual:?})"
                )
            }
            CatalogError::NotFound(w) => write!(f, "not found: {w}"),
            CatalogError::Corrupt(w) => write!(f, "catalogue corrupt: {w}"),
            CatalogError::Injected(w) => write!(f, "injected failure: {w}"),
            CatalogError::Backend(w) => write!(f, "catalogue backend: {w}"),
        }
    }
}

impl std::error::Error for CatalogError {}

impl From<rusqlite::Error> for CatalogError {
    fn from(e: rusqlite::Error) -> Self {
        CatalogError::Sql(e)
    }
}

type Result<T> = std::result::Result<T, CatalogError>;

/// Where a ref points.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefState {
    /// The generation.
    pub generation: String,
    /// Incremented on every move; the compare-and-swap token.
    pub version: i64,
}

/// One entry of a ref's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefMove {
    /// Order of the move.
    pub seq: i64,
    /// Previous generation.
    pub from: Option<String>,
    /// New generation.
    pub to: String,
    /// `publish`, `rollback` or `move`.
    pub reason: String,
    /// Seconds since the epoch.
    pub at: u64,
}

/// The catalogue.
pub struct Catalog {
    conn: Mutex<Connection>,
}

impl std::fmt::Debug for Catalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Catalog")
    }
}

/// Seconds since the Unix epoch.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Catalog {
    /// Opens or creates a catalogue file.
    pub fn open(path: &Path) -> Result<Self> {
        Self::init(Connection::open(path)?)
    }

    /// An in-memory catalogue (tests).
    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(CatalogError::Corrupt(format!(
                "schema version {version} is newer than this CERAG ({SCHEMA_VERSION})"
            )));
        }
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut conn)
    }

    /// Where a ref points, if anywhere.
    pub fn resolve(&self, repo: &str, ref_name: &str) -> Result<Option<RefState>> {
        self.with(|c| ref_state(c, repo, ref_name))
    }

    /// A generation by ID, checksum verified.
    pub fn generation(&self, id: &str) -> Result<Option<GenerationRecord>> {
        self.with(|c| load_generation(c, id))
    }

    /// Generations of a repository, newest first.
    pub fn generations(&self, repo: &str) -> Result<Vec<GenerationRecord>> {
        self.with(|c| {
            let mut stmt =
                c.prepare("SELECT id FROM generation WHERE repo = ?1 ORDER BY created_at DESC, id")?;
            let ids: Vec<String> = stmt
                .query_map([repo], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            ids.iter()
                .filter_map(|id| load_generation(c, id).transpose())
                .collect()
        })
    }

    /// The newest base generation of a commit, if any.
    pub fn base_for_commit(&self, repo: &str, commit: &str) -> Result<Option<GenerationRecord>> {
        let ids: Vec<String> = self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT id FROM generation WHERE repo = ?1 AND commit_id = ?2 ORDER BY created_at DESC, id",
            )?;
            let rows = stmt
                .query_map([repo, commit], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })?;
        for id in ids {
            if let Some(g) = self.generation(&id)?
                && g.kind == crate::generation::GenerationKind::Base
            {
                return Ok(Some(g));
            }
        }
        Ok(None)
    }

    /// SQLite's quick integrity check: `ok`, or the problems found (`cerag doctor`, BP-12).
    pub fn integrity_check(&self) -> Result<String> {
        self.with(|c| {
            let mut stmt = c.prepare("PRAGMA quick_check")?;
            let rows: Vec<String> = stmt
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows.join("; "))
        })
    }

    /// Every generation ID in the catalogue.
    pub fn all_generation_ids(&self) -> Result<Vec<String>> {
        self.with(|c| {
            let mut stmt = c.prepare("SELECT id FROM generation ORDER BY id")?;
            let ids = stmt
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(ids)
        })
    }

    /// Refs of a repository with their states.
    pub fn refs(&self, repo: &str) -> Result<Vec<(String, RefState)>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT ref_name, generation, version FROM ref_pointer WHERE repo = ?1 ORDER BY ref_name",
            )?;
            let rows = stmt
                .query_map([repo], |r| {
                    Ok((
                        r.get(0)?,
                        RefState {
                            generation: r.get(1)?,
                            version: r.get(2)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// A ref's moves, oldest first.
    pub fn history(&self, repo: &str, ref_name: &str) -> Result<Vec<RefMove>> {
        self.with(|c| {
            let mut stmt =
                c.prepare("SELECT seq, from_gen, to_gen, reason, at FROM ref_history WHERE repo = ?1 AND ref_name = ?2 ORDER BY seq")?;
            let rows = stmt
                .query_map([repo, ref_name], |r| {
                    Ok(RefMove { seq: r.get(0)?, from: r.get(1)?, to: r.get(2)?, reason: r.get(3)?, at: r.get::<_, i64>(4)? as u64 })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// Publishes a generation and points `ref_name` at it, atomically (ING-005, INC-060).
    ///
    /// Idempotent: an identical generation is not inserted twice, and a ref already at it is not moved.
    /// `expect` is the ref version the caller read (`None`: the ref must not exist yet). Returns the new
    /// ref state.
    pub fn publish(&self, rec: &GenerationRecord, ref_name: &str, expect: Option<i64>) -> Result<RefState> {
        self.publish_with(rec, ref_name, expect, |_| Ok(()))
    }

    /// [`Catalog::publish`] with a hook run inside the transaction just before commit. A failing hook
    /// aborts the transaction; tests use it to inject crashes.
    pub fn publish_with(
        &self,
        rec: &GenerationRecord,
        ref_name: &str,
        expect: Option<i64>,
        before_commit: impl FnOnce(&str) -> Result<()>,
    ) -> Result<RefState> {
        if !rec.verify() {
            return Err(CatalogError::Corrupt(format!(
                "generation {} fails its checksum",
                rec.id
            )));
        }
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            insert_generation(&tx, rec)?;
            let state = move_ref_in(&tx, &rec.repo, ref_name, &rec.id, expect, "publish")?;
            before_commit(&rec.id)?;
            tx.commit()?;
            Ok(state)
        })
    }

    /// Resolves a lost compare-and-swap race. When `result` is a conflict and the ref now points at
    /// `generation` anyway, another writer (the daemon's indexer, or a concurrent `cerag index`)
    /// published the same generation first: generation IDs are derived from content, so the work is done.
    /// Returns the ref state and whether it was adopted from the other writer; any other conflict stays
    /// an error.
    pub fn adopt_if_same(
        &self,
        result: Result<RefState>,
        repo: &str,
        ref_name: &str,
        generation: &str,
    ) -> Result<(RefState, bool)> {
        match result {
            Ok(s) => Ok((s, false)),
            Err(conflict @ CatalogError::Conflict { .. }) => match self.resolve(repo, ref_name)? {
                Some(s) if s.generation == generation => Ok((s, true)),
                _ => Err(conflict),
            },
            Err(e) => Err(e),
        }
    }

    /// Points a ref at an existing generation of the same repository (compare-and-swap).
    pub fn move_ref(
        &self,
        repo: &str,
        ref_name: &str,
        to: &str,
        expect: Option<i64>,
        reason: &str,
    ) -> Result<RefState> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let state = move_ref_in(&tx, repo, ref_name, to, expect, reason)?;
            tx.commit()?;
            Ok(state)
        })
    }

    /// Moves a ref back to the generation it pointed at before its last move, or to `to` if given. A
    /// pointer move: no data is rebuilt (INC-061).
    pub fn rollback(&self, repo: &str, ref_name: &str, to: Option<&str>) -> Result<RefState> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let cur = ref_state(&tx, repo, ref_name)?.ok_or_else(|| CatalogError::NotFound(format!("ref `{ref_name}`")))?;
            let target = match to {
                Some(t) => t.to_string(),
                None => tx
                    .query_row(
                        "SELECT from_gen FROM ref_history WHERE repo = ?1 AND ref_name = ?2 AND to_gen = ?3 AND from_gen IS NOT NULL
                         ORDER BY seq DESC LIMIT 1",
                        params![repo, ref_name, cur.generation],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()?
                    .ok_or_else(|| CatalogError::NotFound(format!("an earlier generation of `{ref_name}`")))?,
            };
            let state = move_ref_in(&tx, repo, ref_name, &target, Some(cur.version), "rollback")?;
            tx.commit()?;
            Ok(state)
        })
    }

    /// Records that a ref was seen at a commit (for force-push detection and freshness).
    pub fn observe(&self, repo: &str, ref_name: &str, commit: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO ref_observation (repo, ref_name, commit_id, at) VALUES (?1, ?2, ?3, ?4)",
                params![repo, ref_name, commit, now() as i64],
            )?;
            Ok(())
        })
    }

    /// The commits a ref was observed at, oldest first.
    pub fn observations(&self, repo: &str, ref_name: &str) -> Result<Vec<String>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT commit_id FROM ref_observation WHERE repo = ?1 AND ref_name = ?2 ORDER BY seq",
            )?;
            let rows = stmt
                .query_map([repo, ref_name], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// The commits a ref was observed at, with when (Unix seconds), oldest first.
    pub fn observations_at(&self, repo: &str, ref_name: &str) -> Result<Vec<(String, u64)>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT commit_id, at FROM ref_observation WHERE repo = ?1 AND ref_name = ?2 ORDER BY seq",
            )?;
            let rows = stmt
                .query_map([repo, ref_name], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// Sets a repository setting (pause, canaries, quarantine, migrations: BP-25).
    pub fn put_meta(&self, repo: &str, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO repo_meta (repo, key, value, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (repo, key) DO UPDATE SET value = ?3, updated_at = ?4",
                params![repo, key, value, now() as i64],
            )?;
            Ok(())
        })
    }

    /// A repository setting.
    pub fn meta(&self, repo: &str, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            Ok(c.query_row(
                "SELECT value FROM repo_meta WHERE repo = ?1 AND key = ?2",
                [repo, key],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    /// A repository's settings whose keys start with `prefix`, by key.
    pub fn metas(&self, repo: &str, prefix: &str) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT key, value FROM repo_meta WHERE repo = ?1 AND substr(key, 1, length(?2)) = ?2 ORDER BY key",
            )?;
            let rows = stmt
                .query_map([repo, prefix], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// Removes a repository setting. Returns whether it existed.
    pub fn delete_meta(&self, repo: &str, key: &str) -> Result<bool> {
        self.with(|c| Ok(c.execute("DELETE FROM repo_meta WHERE repo = ?1 AND key = ?2", [repo, key])? > 0))
    }

    /// Replaces a repository's package records from one source (BP-26).
    pub fn put_packages(
        &self,
        repo: &str,
        source: crate::packages::Source,
        recs: &[crate::packages::PackageRecord],
    ) -> Result<()> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute(
                "DELETE FROM package WHERE repo = ?1 AND source = ?2",
                [repo, source.as_str()],
            )?;
            for r in recs {
                tx.execute(
                    "INSERT OR REPLACE INTO package
                     (ecosystem, name, version, repo, source, commit_id, generation, root, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        r.ecosystem,
                        r.name,
                        r.version,
                        repo,
                        source.as_str(),
                        r.commit,
                        r.generation,
                        r.root,
                        now() as i64
                    ],
                )?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    fn package_rows(&self, sql: &str, args: &[&str]) -> Result<Vec<crate::packages::PackageRecord>> {
        self.with(|c| {
            let mut stmt = c.prepare(sql)?;
            let rows = stmt
                .query_map(rusqlite::params_from_iter(args.iter()), |r| {
                    let source: String = r.get(4)?;
                    Ok(crate::packages::PackageRecord {
                        ecosystem: r.get(0)?,
                        name: r.get(1)?,
                        version: r.get(2)?,
                        repo: r.get(3)?,
                        source: crate::packages::Source::parse(&source)
                            .unwrap_or(crate::packages::Source::Registry),
                        commit: r.get(5)?,
                        generation: r.get(6)?,
                        root: r.get(7)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// Every record of a package.
    pub fn packages(&self, ecosystem: &str, name: &str) -> Result<Vec<crate::packages::PackageRecord>> {
        self.package_rows(
            "SELECT ecosystem, name, version, repo, source, commit_id, generation, root FROM package
             WHERE ecosystem = ?1 AND name = ?2 ORDER BY repo, version, source",
            &[ecosystem, name],
        )
    }

    /// A repository's package records.
    pub fn repo_packages(&self, repo: &str) -> Result<Vec<crate::packages::PackageRecord>> {
        self.package_rows(
            "SELECT ecosystem, name, version, repo, source, commit_id, generation, root FROM package
             WHERE repo = ?1 ORDER BY ecosystem, name, version, source",
            &[repo],
        )
    }

    /// The commit a ref was last seen at.
    pub fn latest_observation(&self, repo: &str, ref_name: &str) -> Result<Option<String>> {
        self.with(|c| {
            Ok(c.query_row(
                "SELECT commit_id FROM ref_observation WHERE repo = ?1 AND ref_name = ?2 ORDER BY seq DESC LIMIT 1",
                [repo, ref_name],
                |r| r.get(0),
            )
            .optional()?)
        })
    }

    /// Removes a ref and its history (a closed pull request's overlay, INC-021). Its generations become
    /// collectable unless another ref or a pin keeps them. Returns whether the ref existed.
    pub fn delete_ref(&self, repo: &str, ref_name: &str) -> Result<bool> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let n = tx.execute(
                "DELETE FROM ref_pointer WHERE repo = ?1 AND ref_name = ?2",
                [repo, ref_name],
            )?;
            tx.execute(
                "DELETE FROM ref_history WHERE repo = ?1 AND ref_name = ?2",
                [repo, ref_name],
            )?;
            tx.commit()?;
            Ok(n > 0)
        })
    }

    /// Deletes everything the catalogue holds for a repository: refs, their history, observations,
    /// generations and their pins, artefacts and CI data (SEC-064). Segments become unreferenced and are
    /// reclaimed by garbage collection. Returns rows removed per table.
    pub fn purge_repo(&self, repo: &str) -> Result<std::collections::BTreeMap<String, u64>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut out = std::collections::BTreeMap::new();
            for (table, sql) in [
                (
                    "pins",
                    "DELETE FROM gc_root WHERE generation IN (SELECT id FROM generation WHERE repo = ?1)",
                ),
                ("refs", "DELETE FROM ref_pointer WHERE repo = ?1"),
                ("ref_history", "DELETE FROM ref_history WHERE repo = ?1"),
                ("observations", "DELETE FROM ref_observation WHERE repo = ?1"),
                ("generations", "DELETE FROM generation WHERE repo = ?1"),
                ("artefacts", "DELETE FROM artefact WHERE repo = ?1"),
                ("artefact_index", "DELETE FROM artefact_fts WHERE repo = ?1"),
                ("settings", "DELETE FROM repo_meta WHERE repo = ?1"),
                ("packages", "DELETE FROM package WHERE repo = ?1"),
            ] {
                let n = tx.execute(sql, [repo])?;
                out.insert(table.to_string(), n as u64);
            }
            for (table, sql) in [
                ("ci_tests", "DELETE FROM ci_test WHERE repo = ?1"),
                ("ci_jobs", "DELETE FROM ci_job WHERE repo = ?1"),
            ] {
                let n = tx.execute(sql, [repo])?;
                if n != 0 {
                    out.insert(table.to_string(), n as u64);
                }
            }
            tx.commit()?;
            Ok(out)
        })
    }

    /// Stores an artefact unless a newer version is already stored (INC-002: redelivered or reordered
    /// events cannot roll it back). Returns whether it was written.
    pub fn put_artefact(&self, a: &crate::artefact::Artefact) -> Result<bool> {
        let doc = serde_json::to_string(a).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
        let kind = a.kind.as_str();
        let number = a.number as i64;
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let stored: Option<i64> = tx
                .query_row(
                    "SELECT updated_at FROM artefact WHERE repo = ?1 AND kind = ?2 AND number = ?3",
                    params![a.repo, kind, number],
                    |r| r.get(0),
                )
                .optional()?;
            if stored.is_some_and(|t| t > a.updated_at as i64) {
                return Ok(false);
            }
            tx.execute(
                "INSERT OR REPLACE INTO artefact (repo, kind, number, updated_at, doc) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![a.repo, kind, number, a.updated_at as i64, doc],
            )?;
            tx.execute(
                "DELETE FROM artefact_fts WHERE repo = ?1 AND kind = ?2 AND number = ?3",
                params![a.repo, kind, number],
            )?;
            tx.execute(
                "INSERT INTO artefact_fts (repo, kind, number, title, body) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![a.repo, kind, number, a.title, a.search_text()],
            )?;
            tx.commit()?;
            Ok(true)
        })
    }

    /// One artefact.
    pub fn artefact(
        &self,
        repo: &str,
        kind: crate::artefact::ArtefactKind,
        number: u64,
    ) -> Result<Option<crate::artefact::Artefact>> {
        self.with(|c| {
            let doc: Option<String> = c
                .query_row(
                    "SELECT doc FROM artefact WHERE repo = ?1 AND kind = ?2 AND number = ?3",
                    params![repo, kind.as_str(), number as i64],
                    |r| r.get(0),
                )
                .optional()?;
            doc.map(|d| serde_json::from_str(&d).map_err(|e| CatalogError::Corrupt(e.to_string())))
                .transpose()
        })
    }

    /// Artefacts matching a query, best first, with a score (higher is better).
    pub fn search_artefacts(
        &self,
        repo: &str,
        q: &crate::artefact::ArtefactQuery,
    ) -> Result<Vec<(crate::artefact::Artefact, f64)>> {
        let docs: Vec<(String, f64)> = self.with(|c| {
            let rows = match crate::artefact::fts_query(&q.text) {
                Some(fts) => {
                    // bm25 is lower-is-better; titles weigh three times the text.
                    let mut stmt = c.prepare(
                        "SELECT a.doc, -bm25(artefact_fts, 0.0, 0.0, 0.0, 3.0, 1.0) FROM artefact_fts \
                         JOIN artefact a ON a.repo = artefact_fts.repo AND a.kind = artefact_fts.kind \
                         AND a.number = artefact_fts.number \
                         WHERE artefact_fts MATCH ?2 AND artefact_fts.repo = ?1 \
                         ORDER BY bm25(artefact_fts, 0.0, 0.0, 0.0, 3.0, 1.0) LIMIT 500",
                    )?;
                    stmt.query_map(params![repo, fts], |r| Ok((r.get(0)?, r.get(1)?)))?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                }
                None => {
                    let mut stmt = c.prepare(
                        "SELECT doc, updated_at FROM artefact WHERE repo = ?1 ORDER BY updated_at DESC, number DESC LIMIT 500",
                    )?;
                    stmt.query_map(params![repo], |r| {
                        Ok((r.get(0)?, r.get::<_, i64>(1)? as f64))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                }
            };
            Ok(rows)
        })?;
        let mut out = Vec::new();
        for (doc, score) in docs {
            let a: crate::artefact::Artefact =
                serde_json::from_str(&doc).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
            if q.admits(&a) {
                out.push((a, score));
                if out.len() >= q.limit.max(1) {
                    break;
                }
            }
        }
        Ok(out)
    }

    /// Pins a generation so garbage collection keeps it.
    pub fn pin(&self, generation: &str, reason: &str) -> Result<()> {
        self.with(|c| {
            if load_generation(c, generation)?.is_none() {
                return Err(CatalogError::NotFound(format!("generation `{generation}`")));
            }
            c.execute(
                "INSERT OR REPLACE INTO gc_root (generation, reason) VALUES (?1, ?2)",
                params![generation, reason],
            )?;
            Ok(())
        })
    }

    /// Removes a pin.
    pub fn unpin(&self, generation: &str) -> Result<()> {
        self.with(|c| {
            c.execute("DELETE FROM gc_root WHERE generation = ?1", [generation])?;
            Ok(())
        })
    }

    /// Generations garbage collection must keep: every ref's current generation, the last `keep`
    /// distinct generations in each ref's history, and every pin.
    pub fn retained(&self, keep: usize) -> Result<std::collections::BTreeSet<String>> {
        self.with(|c| {
            let mut out = std::collections::BTreeSet::new();
            let mut stmt =
                c.prepare("SELECT generation FROM ref_pointer UNION SELECT generation FROM gc_root")?;
            for g in stmt.query_map([], |r| r.get::<_, String>(0))? {
                out.insert(g?);
            }
            let mut refs = c.prepare("SELECT DISTINCT repo, ref_name FROM ref_history")?;
            let pairs: Vec<(String, String)> = refs
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            let mut hist = c.prepare(
                "SELECT to_gen FROM ref_history WHERE repo = ?1 AND ref_name = ?2 ORDER BY seq DESC",
            )?;
            for (repo, name) in pairs {
                let mut seen = std::collections::BTreeSet::new();
                for g in hist.query_map([&repo, &name], |r| r.get::<_, String>(0))? {
                    let g = g?;
                    if seen.len() >= keep {
                        break;
                    }
                    seen.insert(g);
                }
                out.extend(seen);
            }
            Ok(out)
        })
    }

    /// Repositories with at least one generation, sorted.
    pub fn repos(&self) -> Result<Vec<String>> {
        self.with(|c| {
            let mut stmt = c.prepare("SELECT DISTINCT repo FROM generation ORDER BY repo")?;
            let rows = stmt
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        })
    }

    /// A logical copy of the catalogue (INC-064), in a stable order.
    pub fn export(&self) -> Result<crate::store::Dump> {
        use crate::store::{DUMP_VERSION, Dump, DumpMove, DumpObservation, DumpRef};
        let ids = self.all_generation_ids()?;
        let mut generations = Vec::with_capacity(ids.len());
        for id in &ids {
            if let Some(g) = self.generation(id)? {
                generations.push(g);
            }
        }
        self.with(|c| {
            let mut stmt = c.prepare(
                "SELECT repo, ref_name, generation, version FROM ref_pointer ORDER BY repo, ref_name",
            )?;
            let refs = stmt
                .query_map([], |r| {
                    Ok(DumpRef {
                        repo: r.get(0)?,
                        ref_name: r.get(1)?,
                        generation: r.get(2)?,
                        version: r.get(3)?,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut stmt = c.prepare(
                "SELECT repo, ref_name, from_gen, to_gen, reason, at FROM ref_history ORDER BY seq",
            )?;
            let history = stmt
                .query_map([], |r| {
                    Ok(DumpMove {
                        repo: r.get(0)?,
                        ref_name: r.get(1)?,
                        from: r.get(2)?,
                        to: r.get(3)?,
                        reason: r.get(4)?,
                        at: r.get::<_, i64>(5)? as u64,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut stmt =
                c.prepare("SELECT repo, ref_name, commit_id, at FROM ref_observation ORDER BY seq")?;
            let observations = stmt
                .query_map([], |r| {
                    Ok(DumpObservation {
                        repo: r.get(0)?,
                        ref_name: r.get(1)?,
                        commit: r.get(2)?,
                        at: r.get::<_, i64>(3)? as u64,
                    })
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut stmt = c.prepare("SELECT generation, reason FROM gc_root ORDER BY generation")?;
            let pins = stmt
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(Dump {
                version: DUMP_VERSION,
                generations,
                refs,
                history,
                observations,
                pins,
            })
        })
    }

    /// Loads a dump into this catalogue, which must be empty. One transaction: a failure leaves it empty.
    pub fn import(&self, dump: &crate::store::Dump) -> Result<()> {
        dump.verify()?;
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let n: i64 = tx.query_row("SELECT COUNT(*) FROM generation", [], |r| r.get(0))?;
            if n > 0 {
                return Err(CatalogError::Corrupt("a dump is restored only into an empty catalogue".into()));
            }
            for g in &dump.generations {
                insert_generation(&tx, g)?;
            }
            for r in &dump.refs {
                tx.execute(
                    "INSERT INTO ref_pointer (repo, ref_name, generation, version) VALUES (?1, ?2, ?3, ?4)",
                    params![r.repo, r.ref_name, r.generation, r.version],
                )?;
            }
            for h in &dump.history {
                tx.execute(
                    "INSERT INTO ref_history (repo, ref_name, from_gen, to_gen, reason, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![h.repo, h.ref_name, h.from, h.to, h.reason, h.at as i64],
                )?;
            }
            for o in &dump.observations {
                tx.execute(
                    "INSERT INTO ref_observation (repo, ref_name, commit_id, at) VALUES (?1, ?2, ?3, ?4)",
                    params![o.repo, o.ref_name, o.commit, o.at as i64],
                )?;
            }
            for (g, reason) in &dump.pins {
                tx.execute("INSERT INTO gc_root (generation, reason) VALUES (?1, ?2)", params![g, reason])?;
            }
            tx.commit()?;
            Ok(())
        })
    }

    /// Deletes generation rows not in `keep`, with their history entries. Returns the deleted IDs.
    pub fn forget_except(&self, keep: &std::collections::BTreeSet<String>) -> Result<Vec<String>> {
        self.with(|c| {
            let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let ids: Vec<String> = {
                let mut stmt = tx.prepare("SELECT id FROM generation")?;
                stmt.query_map([], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let mut gone = Vec::new();
            for id in ids.into_iter().filter(|i| !keep.contains(i)) {
                tx.execute("DELETE FROM ref_history WHERE to_gen = ?1", [&id])?;
                tx.execute(
                    "UPDATE ref_history SET from_gen = NULL WHERE from_gen = ?1",
                    [&id],
                )?;
                tx.execute("DELETE FROM generation WHERE id = ?1", [&id])?;
                gone.push(id);
            }
            tx.commit()?;
            Ok(gone)
        })
    }
}

fn ref_state(c: &Connection, repo: &str, ref_name: &str) -> Result<Option<RefState>> {
    Ok(c.query_row(
        "SELECT generation, version FROM ref_pointer WHERE repo = ?1 AND ref_name = ?2",
        [repo, ref_name],
        |r| {
            Ok(RefState {
                generation: r.get(0)?,
                version: r.get(1)?,
            })
        },
    )
    .optional()?)
}

fn load_generation(c: &Connection, id: &str) -> Result<Option<GenerationRecord>> {
    let Some(json) = c
        .query_row("SELECT record FROM generation WHERE id = ?1", [id], |r| {
            r.get::<_, String>(0)
        })
        .optional()?
    else {
        return Ok(None);
    };
    let rec: GenerationRecord =
        serde_json::from_str(&json).map_err(|e| CatalogError::Corrupt(format!("generation {id}: {e}")))?;
    if rec.id != id || !rec.verify() {
        return Err(CatalogError::Corrupt(format!(
            "generation {id} fails its checksum"
        )));
    }
    Ok(Some(rec))
}

fn insert_generation(c: &Connection, rec: &GenerationRecord) -> Result<()> {
    if load_generation(c, &rec.id)?.is_some() {
        return Ok(()); // same identity; the first record (with its creation time) stands
    }
    let json = serde_json::to_string(rec).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
    c.execute(
        "INSERT INTO generation (id, repo, commit_id, record, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![rec.id, rec.repo, rec.commit, json, rec.created_at_unix as i64],
    )?;
    Ok(())
}

fn move_ref_in(
    c: &Connection,
    repo: &str,
    ref_name: &str,
    to: &str,
    expect: Option<i64>,
    reason: &str,
) -> Result<RefState> {
    let target_repo: Option<String> = c
        .query_row("SELECT repo FROM generation WHERE id = ?1", [to], |r| r.get(0))
        .optional()?;
    match target_repo {
        None => return Err(CatalogError::NotFound(format!("generation `{to}`"))),
        Some(r) if r != repo => {
            return Err(CatalogError::NotFound(format!(
                "generation `{to}` in repository `{repo}`"
            )));
        }
        Some(_) => {}
    }
    let cur = ref_state(c, repo, ref_name)?;
    let actual = cur.as_ref().map(|s| s.version);
    if actual != expect {
        return Err(CatalogError::Conflict {
            ref_name: ref_name.to_string(),
            expected: expect,
            actual,
        });
    }
    if let Some(s) = &cur
        && s.generation == to
    {
        return Ok(s.clone()); // already there; not a move
    }
    let version = actual.unwrap_or(0) + 1;
    c.execute(
        "INSERT INTO ref_pointer (repo, ref_name, generation, version) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(repo, ref_name) DO UPDATE SET generation = excluded.generation, version = excluded.version",
        params![repo, ref_name, to, version],
    )?;
    c.execute(
        "INSERT INTO ref_history (repo, ref_name, from_gen, to_gen, reason, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![repo, ref_name, cur.map(|s| s.generation), to, reason, now() as i64],
    )?;
    Ok(RefState {
        generation: to.to_string(),
        version,
    })
}
