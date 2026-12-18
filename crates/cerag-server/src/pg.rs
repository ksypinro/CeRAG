//! The generation catalogue on Postgres (BP-22, INC-060 to INC-062).
//!
//! The schema follows the implementation plan, with three changes:
//! - **Composite keys.** Generation IDs are content hashes that include the repository name, so two
//!   tenants indexing the same repository would produce the same ID. Generations, ref pointers and
//!   pins are keyed by (repository, generation), and every query is scoped to the catalogue's tenant.
//! - **`catalog_name`.** Repositories keep the catalogue's own name (`github.com/acme/payments`,
//!   `local:/path`) next to host, owner and name, so names round-trip exactly.
//! - **`version`** on `ref_pointer`, the compare-and-swap token, and a `ref_history` table for rollback.
//!
//! Publishing inserts the generation and moves the ref in one transaction: the ref row is locked
//! (`FOR UPDATE`), its version compared with the caller's, and updated with `WHERE version = $expected`.
//! A lost race is a [`CatalogError::Conflict`], and the caller retries from the new head (INC-060).
//! Rollback is the same pointer move (INC-061). Migrations run in order under an advisory lock.
//!
//! Connections use TLS ([`client`]): `sslmode=require` is enforced for any host that is not this
//! machine, certificates are always verified, and libpq's `sslrootcert` names an extra authority.

use cerag_catalog::catalog::now;
use cerag_catalog::store::{DUMP_VERSION, Dump, DumpMove, DumpObservation, DumpRef};
use cerag_catalog::{CatalogError, CatalogStore, GenerationRecord, RefMove, RefState};
pub use postgres::Client;
use postgres::{GenericClient, Transaction};
use std::collections::BTreeSet;
use std::sync::Mutex;

type Result<T> = std::result::Result<T, CatalogError>;

fn be(e: postgres::Error) -> CatalogError {
    CatalogError::Backend(e.to_string())
}

/// Removes libpq's `sslrootcert` from a connection string (the driver does not parse it) and returns
/// it. Both the `key=value` and the `postgres://` forms are accepted.
fn split_root_cert(url: &str) -> (String, Option<String>) {
    if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        let Some((base, query)) = url.split_once('?') else {
            return (url.to_string(), None);
        };
        let mut ca = None;
        let kept: Vec<&str> = query
            .split('&')
            .filter(|kv| match kv.strip_prefix("sslrootcert=") {
                Some(v) => {
                    ca = Some(v.to_string());
                    false
                }
                None => true,
            })
            .collect();
        let rest = if kept.is_empty() {
            base.to_string()
        } else {
            format!("{base}?{}", kept.join("&"))
        };
        return (rest, ca);
    }
    let mut ca = None;
    let kept: Vec<&str> = url
        .split_whitespace()
        .filter(|kv| match kv.strip_prefix("sslrootcert=") {
            Some(v) => {
                ca = Some(v.to_string());
                false
            }
            None => true,
        })
        .collect();
    (kept.join(" "), ca)
}

/// Connects with TLS. A host that is not this machine requires TLS (`sslmode=disable` is refused and
/// `prefer` becomes `require`); loopback hosts and Unix sockets use TLS when the server offers it.
/// The server certificate is always verified, against the platform's roots and `sslrootcert`.
pub fn client(url: &str) -> Result<Client> {
    client_in(url, None)
}

/// [`client`] with `search_path` set to one schema: the tenant's namespace (SEC-023).
pub fn client_in(url: &str, schema: Option<&str>) -> Result<Client> {
    use postgres::config::{Host, SslMode};
    let (url, ca) = split_root_cert(url);
    let mut config: postgres::Config = url.parse().map_err(be)?;
    if let Some(schema) = schema {
        if !schema
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        {
            return Err(CatalogError::Backend(format!("invalid schema name {schema:?}")));
        }
        config.options(&format!("-c search_path={schema}"));
    }
    let remote = config.get_hosts().iter().any(|h| match h {
        Host::Tcp(name) => !crate::tls::is_loopback(name),
        #[allow(unreachable_patterns)]
        _ => false,
    }) || config.get_hostaddrs().iter().any(|a| !a.is_loopback());
    if remote {
        match config.get_ssl_mode() {
            SslMode::Disable => {
                return Err(CatalogError::Backend(
                    "refusing sslmode=disable to a host that is not this machine (SEC-061)".into(),
                ));
            }
            _ => {
                config.ssl_mode(SslMode::Require);
            }
        }
    }
    let tls = crate::tls::client_config(ca.as_deref().map(std::path::Path::new))
        .map_err(|e| CatalogError::Backend(e.to_string()))?;
    config
        .connect(tokio_postgres_rustls::MakeRustlsConnect::new(tls))
        .map_err(be)
}

/// Whether a connection uses TLS: asks the server through `pg_stat_ssl`.
pub fn uses_tls(c: &mut Client) -> Result<bool> {
    let row = c
        .query_one("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()", &[])
        .map_err(be)?;
    Ok(row.get(0))
}

/// Schema migrations, applied in order. Never edit an applied one; add the next.
pub const MIGRATIONS: &[(i32, &str)] = &[
    (
        1,
        "
CREATE TABLE tenant (
    id          UUID PRIMARY KEY,
    name        TEXT NOT NULL UNIQUE,
    kms_key_ref TEXT NOT NULL,
    region      TEXT NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE TABLE repository (
    id             UUID PRIMARY KEY,
    tenant_id      UUID NOT NULL REFERENCES tenant,
    host           TEXT NOT NULL,
    owner          TEXT NOT NULL,
    name           TEXT NOT NULL,
    catalog_name   TEXT NOT NULL,
    default_branch TEXT NOT NULL DEFAULT 'main',
    visibility     TEXT NOT NULL DEFAULT 'private',
    config         JSONB NOT NULL DEFAULT '{}',
    UNIQUE (tenant_id, host, owner, name),
    UNIQUE (tenant_id, catalog_name)
);
CREATE TABLE generation (
    repo_id        UUID NOT NULL REFERENCES repository,
    id             TEXT NOT NULL,
    commit_sha     TEXT NOT NULL,
    parent_id      TEXT,
    kind           TEXT NOT NULL CHECK (kind IN ('base', 'overlay')),
    root_manifest  TEXT NOT NULL,
    layers         JSONB NOT NULL,
    extractor_set  TEXT NOT NULL,
    model_versions JSONB NOT NULL,
    stats          JSONB NOT NULL,
    checksum       TEXT NOT NULL,
    record         JSONB NOT NULL,
    created_unix   BIGINT NOT NULL,
    created_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, id)
);
CREATE INDEX generation_commit ON generation (repo_id, commit_sha);
CREATE TABLE ref_pointer (
    repo_id       UUID NOT NULL REFERENCES repository,
    ref_name      TEXT NOT NULL,
    generation_id TEXT NOT NULL,
    version       BIGINT NOT NULL,
    updated_at    TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (repo_id, ref_name),
    FOREIGN KEY (repo_id, generation_id) REFERENCES generation (repo_id, id)
);
CREATE TABLE ref_history (
    seq       BIGSERIAL PRIMARY KEY,
    repo_id   UUID NOT NULL REFERENCES repository,
    ref_name  TEXT NOT NULL,
    from_gen  TEXT,
    to_gen    TEXT NOT NULL,
    reason    TEXT NOT NULL,
    at_unix   BIGINT NOT NULL
);
CREATE INDEX ref_history_ref ON ref_history (repo_id, ref_name, seq);
CREATE TABLE overlay (
    id              TEXT PRIMARY KEY,
    repo_id         UUID NOT NULL REFERENCES repository,
    base_generation TEXT NOT NULL,
    owner_kind      TEXT NOT NULL,
    owner_ref       TEXT NOT NULL,
    expires_at      TIMESTAMPTZ NOT NULL
);
CREATE TABLE ref_observation (
    seq         BIGSERIAL PRIMARY KEY,
    repo_id     UUID NOT NULL REFERENCES repository,
    ref_name    TEXT NOT NULL,
    commit_sha  TEXT NOT NULL,
    observed_at BIGINT NOT NULL,
    source      TEXT NOT NULL DEFAULT 'index'
);
CREATE TABLE gc_root (
    repo_id       UUID NOT NULL,
    generation_id TEXT NOT NULL,
    reason        TEXT NOT NULL,
    until         TIMESTAMPTZ,
    PRIMARY KEY (repo_id, generation_id),
    FOREIGN KEY (repo_id, generation_id) REFERENCES generation (repo_id, id)
);
",
    ),
    (
        2,
        "
CREATE INDEX ref_observation_ref ON ref_observation (repo_id, ref_name, seq);
CREATE TABLE artefact (
    repo_id    UUID NOT NULL REFERENCES repository,
    kind       TEXT NOT NULL,
    number     BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    doc        JSONB NOT NULL,
    search     TSVECTOR NOT NULL,
    PRIMARY KEY (repo_id, kind, number)
);
CREATE INDEX artefact_search ON artefact USING GIN (search);
",
    ),
    (
        3,
        "
CREATE TABLE repo_access (
    repo       TEXT PRIMARY KEY,
    host       TEXT NOT NULL,
    owner      TEXT NOT NULL,
    visibility TEXT NOT NULL CHECK (visibility IN ('public', 'authenticated', 'private')),
    synced_at  BIGINT NOT NULL
);
CREATE INDEX repo_access_owner ON repo_access (host, lower(owner));
CREATE TABLE repo_reader (
    repo  TEXT NOT NULL REFERENCES repo_access ON DELETE CASCADE,
    login TEXT NOT NULL,
    PRIMARY KEY (repo, login)
);
CREATE INDEX repo_reader_login ON repo_reader (login);
CREATE SEQUENCE access_epoch;
CREATE TABLE breakglass_grant (
    id         TEXT PRIMARY KEY,
    operator   TEXT NOT NULL,
    repos      JSONB NOT NULL,
    reason     TEXT NOT NULL,
    granted_by TEXT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE TABLE audit_log (
    seq    BIGINT PRIMARY KEY,
    at_ms  BIGINT NOT NULL,
    record JSONB NOT NULL,
    hash   TEXT NOT NULL
);
CREATE FUNCTION audit_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'audit_log is append-only';
END
$$;
CREATE TRIGGER audit_no_change BEFORE UPDATE OR DELETE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_append_only();
CREATE TRIGGER audit_no_truncate BEFORE TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION audit_append_only();
",
    ),
    (
        4,
        "
CREATE TABLE repo_meta (
    repo       TEXT NOT NULL,
    key        TEXT NOT NULL,
    value      TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (repo, key)
);
",
    ),
    (
        5,
        "
CREATE TABLE package (
    ecosystem  TEXT NOT NULL,
    name       TEXT NOT NULL,
    version    TEXT NOT NULL,
    repo       TEXT NOT NULL,
    source     TEXT NOT NULL,
    commit_sha TEXT NOT NULL,
    generation TEXT,
    root       TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (ecosystem, name, version, repo, source)
);
CREATE INDEX package_repo ON package (repo, source);
",
    ),
    (
        6,
        "
CREATE TABLE repo_path_rules (
    repo      TEXT PRIMARY KEY,
    rules     JSONB NOT NULL,
    source    TEXT NOT NULL,
    synced_at BIGINT NOT NULL
);
",
    ),
];

fn package_row(r: &postgres::Row) -> cerag_catalog::packages::PackageRecord {
    let source: String = r.get(4);
    cerag_catalog::packages::PackageRecord {
        ecosystem: r.get(0),
        name: r.get(1),
        version: r.get(2),
        repo: r.get(3),
        source: cerag_catalog::packages::Source::parse(&source)
            .unwrap_or(cerag_catalog::packages::Source::Registry),
        commit: r.get(5),
        generation: r.get(6),
        root: r.get(7),
    }
}

/// The schema holding a tenant's tables: its namespace (SEC-023).
pub fn schema_name(tenant: &str) -> String {
    let id = uuid_of(&["tenant", tenant]).replace('-', "");
    format!("cerag_t_{}", &id[..20])
}

/// A UUID derived from a name, so the same tenant or repository always gets the same ID.
pub fn uuid_of(parts: &[&str]) -> String {
    let h = blake3::hash(parts.join("\0").as_bytes());
    let b = h.as_bytes();
    let hex: String = b[..16].iter().map(|x| format!("{x:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Splits a catalogue name into host, owner and name: `github.com/acme/payments` has all three; other
/// names (`local:/path`) are kept whole as the name.
fn split_name(repo: &str) -> (String, String, String) {
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() == 3 && parts[0].contains('.') && !repo.contains(':') {
        (parts[0].into(), parts[1].into(), parts[2].into())
    } else {
        (String::new(), String::new(), repo.into())
    }
}

/// Applies pending migrations; returns the schema version.
pub fn migrate(client: &mut Client) -> Result<i32> {
    let mut tx = client.transaction().map_err(be)?;
    // One migrator at a time across every process.
    tx.execute("SELECT pg_advisory_xact_lock(7300001)", &[])
        .map_err(be)?;
    tx.batch_execute(
        "CREATE TABLE IF NOT EXISTS schema_migrations (version INT PRIMARY KEY, applied_at TIMESTAMPTZ NOT NULL DEFAULT now())",
    )
    .map_err(be)?;
    let current: i32 = tx
        .query_one("SELECT COALESCE(MAX(version), 0) FROM schema_migrations", &[])
        .map_err(be)?
        .get(0);
    let latest = MIGRATIONS.last().map_or(0, |m| m.0);
    if current > latest {
        return Err(CatalogError::Corrupt(format!(
            "the catalogue schema is at version {current}, newer than this CERAG ({latest})"
        )));
    }
    for (v, sql) in MIGRATIONS.iter().filter(|m| m.0 > current) {
        tx.batch_execute(sql).map_err(be)?;
        tx.execute("INSERT INTO schema_migrations (version) VALUES ($1)", &[v])
            .map_err(be)?;
    }
    tx.commit().map_err(be)?;
    Ok(latest)
}

/// A tenant's view of a Postgres catalogue.
pub struct PgCatalog {
    url: String,
    tenant: String,
    schema: String,
    pool: Mutex<Vec<Client>>,
}

impl std::fmt::Debug for PgCatalog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgCatalog").field("tenant", &self.tenant).finish()
    }
}

/// A tenant's registration.
#[derive(Debug, Clone)]
pub struct Tenant {
    /// Name.
    pub name: String,
    /// The key-encryption key that wraps its data key (a KMS reference).
    pub kms_key_ref: String,
    /// Region its data lives in.
    pub region: String,
}

impl PgCatalog {
    /// Connects, creates the tenant's schema and migrates it, and registers the tenant if it is new.
    ///
    /// Each tenant's tables live in a schema of their own, and every connection's `search_path` names
    /// only that schema: a tenant is selected by choosing its namespace, never by a filter
    /// expression (SEC-023). Queries still carry the tenant's ID as well.
    pub fn connect(url: &str, tenant: &Tenant) -> Result<Self> {
        let schema = schema_name(&tenant.name);
        {
            let mut admin = client(url)?;
            let mut tx = admin.transaction().map_err(be)?;
            tx.execute("SELECT pg_advisory_xact_lock(7300001)", &[])
                .map_err(be)?;
            tx.batch_execute(&format!("CREATE SCHEMA IF NOT EXISTS {schema}"))
                .map_err(be)?;
            tx.commit().map_err(be)?;
        }
        let mut c = client_in(url, Some(&schema))?;
        migrate(&mut c)?;
        let id = uuid_of(&["tenant", &tenant.name]);
        c.execute(
            "INSERT INTO tenant (id, name, kms_key_ref, region) VALUES ($1::text::uuid, $2, $3, $4) ON CONFLICT (id) DO NOTHING",
            &[&id, &tenant.name, &tenant.kms_key_ref, &tenant.region],
        )
        .map_err(be)?;
        Ok(Self {
            url: url.to_string(),
            tenant: id,
            schema,
            pool: Mutex::new(vec![c]),
        })
    }

    /// The tenant's schema.
    pub fn schema(&self) -> &str {
        &self.schema
    }

    /// The tenant's ID.
    pub fn tenant_id(&self) -> &str {
        &self.tenant
    }

    fn with<T>(&self, f: impl FnOnce(&mut Client) -> Result<T>) -> Result<T> {
        let taken = self.pool.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let mut c = match taken {
            Some(c) if !c.is_closed() => c,
            _ => client_in(&self.url, Some(&self.schema))?,
        };
        let r = f(&mut c);
        if !c.is_closed() {
            self.pool.lock().unwrap_or_else(|e| e.into_inner()).push(c);
        }
        r
    }

    /// Records the KEK that now wraps the tenant's data keys (after [`crate::crypt::rewrap`]).
    pub fn set_kms_key_ref(&self, key_ref: &str) -> Result<()> {
        let tenant = self.tenant.clone();
        self.with(|c| {
            c.execute(
                "UPDATE tenant SET kms_key_ref = $2 WHERE id = $1::text::uuid",
                &[&tenant, &key_ref],
            )
            .map(|_| ())
            .map_err(be)
        })
    }

    /// The KEK recorded for the tenant.
    pub fn kms_key_ref(&self) -> Result<String> {
        let tenant = self.tenant.clone();
        self.with(|c| {
            c.query_one(
                "SELECT kms_key_ref FROM tenant WHERE id = $1::text::uuid",
                &[&tenant],
            )
            .map(|r| r.get(0))
            .map_err(be)
        })
    }

    /// Whether this catalogue's connections use TLS.
    pub fn uses_tls(&self) -> Result<bool> {
        self.with(uses_tls)
    }

    fn repo_id(&self, repo: &str) -> String {
        uuid_of(&["repo", &self.tenant, repo])
    }

    fn ensure_repo(&self, tx: &mut Transaction<'_>, repo: &str) -> Result<String> {
        let id = self.repo_id(repo);
        let (host, owner, name) = split_name(repo);
        tx.execute(
            "INSERT INTO repository (id, tenant_id, host, owner, name, catalog_name)
             VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5, $6) ON CONFLICT (id) DO NOTHING",
            &[&id, &self.tenant, &host, &owner, &name, &repo],
        )
        .map_err(be)?;
        Ok(id)
    }

    fn ref_state(
        c: &mut impl GenericClient,
        repo_id: &str,
        ref_name: &str,
        lock: bool,
    ) -> Result<Option<RefState>> {
        let sql = if lock {
            "SELECT generation_id, version FROM ref_pointer WHERE repo_id = $1::text::uuid AND ref_name = $2 FOR UPDATE"
        } else {
            "SELECT generation_id, version FROM ref_pointer WHERE repo_id = $1::text::uuid AND ref_name = $2"
        };
        Ok(c.query_opt(sql, &[&repo_id, &ref_name])
            .map_err(be)?
            .map(|r| RefState {
                generation: r.get(0),
                version: r.get(1),
            }))
    }

    fn load(
        c: &mut impl GenericClient,
        repo_id: Option<&str>,
        tenant: &str,
        id: &str,
    ) -> Result<Option<GenerationRecord>> {
        let row = match repo_id {
            Some(r) => c
                .query_opt(
                    "SELECT record::text FROM generation WHERE repo_id = $1::text::uuid AND id = $2",
                    &[&r, &id],
                )
                .map_err(be)?,
            None => c
                .query_opt(
                    "SELECT g.record::text FROM generation g JOIN repository r ON r.id = g.repo_id
                     WHERE r.tenant_id = $1::text::uuid AND g.id = $2 LIMIT 1",
                    &[&tenant, &id],
                )
                .map_err(be)?,
        };
        let Some(row) = row else { return Ok(None) };
        let json: String = row.get(0);
        let rec: GenerationRecord = serde_json::from_str(&json)
            .map_err(|e| CatalogError::Corrupt(format!("generation {id}: {e}")))?;
        if rec.id != id || !rec.verify() {
            return Err(CatalogError::Corrupt(format!(
                "generation {id} fails its checksum"
            )));
        }
        Ok(Some(rec))
    }

    fn insert(tx: &mut Transaction<'_>, repo_id: &str, rec: &GenerationRecord) -> Result<()> {
        let json = serde_json::to_string(rec).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
        let kind = match rec.kind {
            cerag_catalog::GenerationKind::Base => "base",
            cerag_catalog::GenerationKind::Overlay => "overlay",
        };
        let j = |v: &dyn erased::Json| v.json();
        tx.execute(
            "INSERT INTO generation (repo_id, id, commit_sha, parent_id, kind, root_manifest, layers, extractor_set,
                model_versions, stats, checksum, record, created_unix)
             VALUES ($1::text::uuid, $2, $3, $4, $5, $6, $7::text::jsonb, $8, $9::text::jsonb, $10::text::jsonb, $11,
                $12::text::jsonb, $13)
             ON CONFLICT (repo_id, id) DO NOTHING",
            &[
                &repo_id,
                &rec.id,
                &rec.commit,
                &rec.parent,
                &kind,
                &rec.root_manifest,
                &j(&rec.layers),
                &rec.extractor_set,
                &j(&rec.model_versions),
                &j(&rec.stats),
                &rec.checksum,
                &json,
                &(rec.created_at_unix as i64),
            ],
        )
        .map_err(be)?;
        Ok(())
    }

    fn move_in(
        tx: &mut Transaction<'_>,
        repo_id: &str,
        ref_name: &str,
        to: &str,
        expect: Option<i64>,
        reason: &str,
    ) -> Result<RefState> {
        let exists = tx
            .query_opt(
                "SELECT 1 FROM generation WHERE repo_id = $1::text::uuid AND id = $2",
                &[&repo_id, &to],
            )
            .map_err(be)?
            .is_some();
        if !exists {
            return Err(CatalogError::NotFound(format!(
                "generation `{to}` in this repository"
            )));
        }
        let cur = Self::ref_state(tx, repo_id, ref_name, true)?;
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
            return Ok(s.clone());
        }
        let version = actual.unwrap_or(0) + 1;
        let n = match expect {
            None => tx
                .execute(
                    "INSERT INTO ref_pointer (repo_id, ref_name, generation_id, version) VALUES ($1::text::uuid, $2, $3, $4)
                     ON CONFLICT (repo_id, ref_name) DO NOTHING",
                    &[&repo_id, &ref_name, &to, &version],
                )
                .map_err(be)?,
            Some(e) => tx
                .execute(
                    "UPDATE ref_pointer SET generation_id = $3, version = $4, updated_at = now()
                     WHERE repo_id = $1::text::uuid AND ref_name = $2 AND version = $5",
                    &[&repo_id, &ref_name, &to, &version, &e],
                )
                .map_err(be)?,
        };
        if n == 0 {
            // A concurrent publish won between our read and our write.
            return Err(CatalogError::Conflict {
                ref_name: ref_name.to_string(),
                expected: expect,
                actual: None,
            });
        }
        let from = cur.map(|s| s.generation);
        tx.execute(
            "INSERT INTO ref_history (repo_id, ref_name, from_gen, to_gen, reason, at_unix) VALUES ($1::text::uuid, $2, $3, $4, $5, $6)",
            &[&repo_id, &ref_name, &from, &to, &reason, &(now() as i64)],
        )
        .map_err(be)?;
        Ok(RefState {
            generation: to.to_string(),
            version,
        })
    }

    /// Retention (SEC-063): removes observations, ref history (keeping each ref's newest entry), idle
    /// pull-request overlays and closed artefacts older than the given Unix cutoffs (`None` keeps).
    pub fn retention(
        &self,
        observations: Option<i64>,
        history: Option<i64>,
        overlays: Option<i64>,
        closed: Option<i64>,
    ) -> Result<std::collections::BTreeMap<String, u64>> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let mut out = std::collections::BTreeMap::new();
            if let Some(t) = observations {
                let n = tx
                    .execute("DELETE FROM ref_observation WHERE observed_at < $1", &[&t])
                    .map_err(be)?;
                out.insert("observations".to_string(), n);
            }
            if let Some(t) = overlays {
                // A pull-request ref whose pointer has not moved since the cutoff.
                let n = tx
                    .execute(
                        "WITH stale AS (
                            DELETE FROM ref_pointer p
                            WHERE p.ref_name LIKE 'pull/%' AND p.updated_at < to_timestamp($1::bigint)
                            RETURNING p.repo_id, p.ref_name)
                         DELETE FROM ref_history h USING stale s
                         WHERE h.repo_id = s.repo_id AND h.ref_name = s.ref_name",
                        &[&t],
                    )
                    .map_err(be)?;
                out.insert("overlay_history".to_string(), n);
            }
            if let Some(t) = history {
                let n = tx
                    .execute(
                        "DELETE FROM ref_history h WHERE h.at_unix < $1
                         AND h.seq <> (SELECT max(seq) FROM ref_history x
                                       WHERE x.repo_id = h.repo_id AND x.ref_name = h.ref_name)",
                        &[&t],
                    )
                    .map_err(be)?;
                out.insert("ref_history".to_string(), n);
            }
            if let Some(t) = closed {
                let n = tx
                    .execute(
                        "DELETE FROM artefact WHERE updated_at < $1 AND doc->>'state' IN ('closed', 'merged')",
                        &[&t],
                    )
                    .map_err(be)?;
                out.insert("closed_artefacts".to_string(), n);
            }
            tx.commit().map_err(be)?;
            Ok(out)
        })
    }

    /// Removes everything of this tenant, the tenant included (tests and offboarding): its schema is
    /// dropped. The handle is unusable afterwards. Returns rows removed per table.
    pub fn purge(&self) -> Result<std::collections::BTreeMap<String, u64>> {
        let mut counts = std::collections::BTreeMap::new();
        self.with(|c| {
            for t in [
                "repository",
                "generation",
                "ref_pointer",
                "ref_history",
                "ref_observation",
                "overlay",
                "gc_root",
                "artefact",
                "repo_meta",
                "package",
                "repo_access",
                "repo_reader",
                "repo_path_rules",
                "breakglass_grant",
                "audit_log",
            ] {
                let n: i64 = c
                    .query_one(&format!("SELECT count(*) FROM {t}"), &[])
                    .map_err(be)?
                    .get(0);
                counts.insert(t.to_string(), n as u64);
            }
            Ok(())
        })?;
        self.pool.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut admin = client(&self.url)?;
        admin
            .batch_execute(&format!("DROP SCHEMA IF EXISTS {} CASCADE", self.schema))
            .map_err(be)?;
        Ok(counts)
    }
}

/// JSON text of serialisable values, for the JSONB columns.
mod erased {
    pub trait Json {
        fn json(&self) -> String;
    }
    impl<T: serde::Serialize> Json for T {
        fn json(&self) -> String {
            serde_json::to_string(self).unwrap_or_else(|_| "null".into())
        }
    }
}

impl CatalogStore for PgCatalog {
    fn resolve(&self, repo: &str, ref_name: &str) -> Result<Option<RefState>> {
        let r = self.repo_id(repo);
        self.with(|c| Self::ref_state(c, &r, ref_name, false))
    }

    fn generation(&self, id: &str) -> Result<Option<GenerationRecord>> {
        let t = self.tenant.clone();
        self.with(|c| Self::load(c, None, &t, id))
    }

    fn generations(&self, repo: &str) -> Result<Vec<GenerationRecord>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            let ids: Vec<String> = c
                .query(
                    "SELECT id FROM generation WHERE repo_id = $1::text::uuid ORDER BY created_unix DESC, id",
                    &[&r],
                )
                .map_err(be)?
                .iter()
                .map(|row| row.get(0))
                .collect();
            ids.iter()
                .filter_map(|id| Self::load(c, Some(&r), "", id).transpose())
                .collect()
        })
    }

    fn repos(&self) -> Result<Vec<String>> {
        let t = self.tenant.clone();
        self.with(|c| {
            Ok(c.query(
                "SELECT r.catalog_name FROM repository r WHERE r.tenant_id = $1::text::uuid
                 AND EXISTS (SELECT 1 FROM generation g WHERE g.repo_id = r.id) ORDER BY r.catalog_name",
                &[&t],
            )
            .map_err(be)?
            .iter()
            .map(|row| row.get(0))
            .collect())
        })
    }

    fn refs(&self, repo: &str) -> Result<Vec<(String, RefState)>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            Ok(c.query(
                "SELECT ref_name, generation_id, version FROM ref_pointer WHERE repo_id = $1::text::uuid ORDER BY ref_name",
                &[&r],
            )
            .map_err(be)?
            .iter()
            .map(|row| {
                (
                    row.get(0),
                    RefState {
                        generation: row.get(1),
                        version: row.get(2),
                    },
                )
            })
            .collect())
        })
    }

    fn history(&self, repo: &str, ref_name: &str) -> Result<Vec<RefMove>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            Ok(c.query(
                "SELECT seq, from_gen, to_gen, reason, at_unix FROM ref_history WHERE repo_id = $1::text::uuid AND ref_name = $2 ORDER BY seq",
                &[&r, &ref_name],
            )
            .map_err(be)?
            .iter()
            .map(|row| RefMove {
                seq: row.get(0),
                from: row.get(1),
                to: row.get(2),
                reason: row.get(3),
                at: row.get::<_, i64>(4) as u64,
            })
            .collect())
        })
    }

    fn publish(&self, rec: &GenerationRecord, ref_name: &str, expect: Option<i64>) -> Result<RefState> {
        if !rec.verify() {
            return Err(CatalogError::Corrupt(format!(
                "generation {} fails its checksum",
                rec.id
            )));
        }
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let repo_id = self.ensure_repo(&mut tx, &rec.repo)?;
            Self::insert(&mut tx, &repo_id, rec)?;
            let s = Self::move_in(&mut tx, &repo_id, ref_name, &rec.id, expect, "publish")?;
            tx.commit().map_err(be)?;
            Ok(s)
        })
    }

    fn move_ref(
        &self,
        repo: &str,
        ref_name: &str,
        to: &str,
        expect: Option<i64>,
        reason: &str,
    ) -> Result<RefState> {
        let r = self.repo_id(repo);
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let s = Self::move_in(&mut tx, &r, ref_name, to, expect, reason)?;
            tx.commit().map_err(be)?;
            Ok(s)
        })
    }

    fn rollback(&self, repo: &str, ref_name: &str, to: Option<&str>) -> Result<RefState> {
        let r = self.repo_id(repo);
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let cur = Self::ref_state(&mut tx, &r, ref_name, true)?
                .ok_or_else(|| CatalogError::NotFound(format!("ref `{ref_name}`")))?;
            let target = match to {
                Some(t) => t.to_string(),
                None => tx
                    .query_opt(
                        "SELECT from_gen FROM ref_history WHERE repo_id = $1::text::uuid AND ref_name = $2 AND to_gen = $3
                         AND from_gen IS NOT NULL ORDER BY seq DESC LIMIT 1",
                        &[&r, &ref_name, &cur.generation],
                    )
                    .map_err(be)?
                    .map(|row| row.get::<_, String>(0))
                    .ok_or_else(|| CatalogError::NotFound(format!("an earlier generation of `{ref_name}`")))?,
            };
            let s = Self::move_in(&mut tx, &r, ref_name, &target, Some(cur.version), "rollback")?;
            tx.commit().map_err(be)?;
            Ok(s)
        })
    }

    fn observe(&self, repo: &str, ref_name: &str, commit: &str) -> Result<()> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let r = self.ensure_repo(&mut tx, repo)?;
            tx.execute(
                "INSERT INTO ref_observation (repo_id, ref_name, commit_sha, observed_at) VALUES ($1::text::uuid, $2, $3, $4)",
                &[&r, &ref_name, &commit, &(now() as i64)],
            )
            .map_err(be)?;
            tx.commit().map_err(be)
        })
    }

    fn observations_at(&self, repo: &str, ref_name: &str) -> Result<Vec<(String, u64)>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            Ok(c.query(
                "SELECT commit_sha, observed_at FROM ref_observation WHERE repo_id = $1::text::uuid AND ref_name = $2 ORDER BY seq",
                &[&r, &ref_name],
            )
            .map_err(be)?
            .iter()
            .map(|row| (row.get::<_, String>(0), row.get::<_, i64>(1) as u64))
            .collect())
        })
    }

    fn put_meta(&self, repo: &str, key: &str, value: &str) -> Result<()> {
        self.with(|c| {
            c.execute(
                "INSERT INTO repo_meta (repo, key, value, updated_at) VALUES ($1, $2, $3, $4)
                 ON CONFLICT (repo, key) DO UPDATE SET value = $3, updated_at = $4",
                &[&repo, &key, &value, &(now() as i64)],
            )
            .map_err(be)?;
            Ok(())
        })
    }

    fn meta(&self, repo: &str, key: &str) -> Result<Option<String>> {
        self.with(|c| {
            Ok(c.query_opt(
                "SELECT value FROM repo_meta WHERE repo = $1 AND key = $2",
                &[&repo, &key],
            )
            .map_err(be)?
            .map(|r| r.get(0)))
        })
    }

    fn metas(&self, repo: &str, prefix: &str) -> Result<Vec<(String, String)>> {
        self.with(|c| {
            Ok(c.query(
                "SELECT key, value FROM repo_meta WHERE repo = $1 AND left(key, length($2)) = $2 ORDER BY key",
                &[&repo, &prefix],
            )
            .map_err(be)?
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect())
        })
    }

    fn delete_meta(&self, repo: &str, key: &str) -> Result<bool> {
        self.with(|c| {
            Ok(c.execute(
                "DELETE FROM repo_meta WHERE repo = $1 AND key = $2",
                &[&repo, &key],
            )
            .map_err(be)?
                > 0)
        })
    }

    fn put_packages(
        &self,
        repo: &str,
        source: cerag_catalog::packages::Source,
        recs: &[cerag_catalog::packages::PackageRecord],
    ) -> Result<()> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            tx.execute(
                "DELETE FROM package WHERE repo = $1 AND source = $2",
                &[&repo, &source.as_str()],
            )
            .map_err(be)?;
            let stmt = tx
                .prepare(
                    "INSERT INTO package (ecosystem, name, version, repo, source, commit_sha, generation, root, updated_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
                     ON CONFLICT (ecosystem, name, version, repo, source) DO UPDATE
                     SET commit_sha = $6, generation = $7, root = $8, updated_at = $9",
                )
                .map_err(be)?;
            for r in recs {
                tx.execute(
                    &stmt,
                    &[
                        &r.ecosystem,
                        &r.name,
                        &r.version,
                        &repo,
                        &source.as_str(),
                        &r.commit,
                        &r.generation,
                        &r.root,
                        &(now() as i64),
                    ],
                )
                .map_err(be)?;
            }
            tx.commit().map_err(be)?;
            Ok(())
        })
    }

    fn packages(&self, ecosystem: &str, name: &str) -> Result<Vec<cerag_catalog::packages::PackageRecord>> {
        self.with(|c| {
            Ok(c.query(
                "SELECT ecosystem, name, version, repo, source, commit_sha, generation, root FROM package
                 WHERE ecosystem = $1 AND name = $2 ORDER BY repo, version, source",
                &[&ecosystem, &name],
            )
            .map_err(be)?
            .iter()
            .map(package_row)
            .collect())
        })
    }

    fn repo_packages(&self, repo: &str) -> Result<Vec<cerag_catalog::packages::PackageRecord>> {
        self.with(|c| {
            Ok(c.query(
                "SELECT ecosystem, name, version, repo, source, commit_sha, generation, root FROM package
                 WHERE repo = $1 ORDER BY ecosystem, name, version, source",
                &[&repo],
            )
            .map_err(be)?
            .iter()
            .map(package_row)
            .collect())
        })
    }

    fn observations(&self, repo: &str, ref_name: &str) -> Result<Vec<String>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            Ok(c.query(
                "SELECT commit_sha FROM ref_observation WHERE repo_id = $1::text::uuid AND ref_name = $2 ORDER BY seq",
                &[&r, &ref_name],
            )
            .map_err(be)?
            .iter()
            .map(|row| row.get(0))
            .collect())
        })
    }

    fn latest_observation(&self, repo: &str, ref_name: &str) -> Result<Option<String>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            Ok(c.query_opt(
                "SELECT commit_sha FROM ref_observation WHERE repo_id = $1::text::uuid AND ref_name = $2 ORDER BY seq DESC LIMIT 1",
                &[&r, &ref_name],
            )
            .map_err(be)?
            .map(|row| row.get(0)))
        })
    }

    fn purge_repo(&self, repo: &str) -> Result<std::collections::BTreeMap<String, u64>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let mut out = std::collections::BTreeMap::new();
            for (name, sql) in [
                ("pins", "DELETE FROM gc_root WHERE repo_id = $1::text::uuid"),
                (
                    "ref_history",
                    "DELETE FROM ref_history WHERE repo_id = $1::text::uuid",
                ),
                (
                    "observations",
                    "DELETE FROM ref_observation WHERE repo_id = $1::text::uuid",
                ),
                ("refs", "DELETE FROM ref_pointer WHERE repo_id = $1::text::uuid"),
                ("overlays", "DELETE FROM overlay WHERE repo_id = $1::text::uuid"),
                ("artefacts", "DELETE FROM artefact WHERE repo_id = $1::text::uuid"),
                (
                    "generations",
                    "DELETE FROM generation WHERE repo_id = $1::text::uuid",
                ),
                ("repository", "DELETE FROM repository WHERE id = $1::text::uuid"),
            ] {
                let n = tx.execute(sql, &[&r]).map_err(be)?;
                out.insert(name.to_string(), n);
            }
            let n = tx
                .execute("DELETE FROM repo_meta WHERE repo = $1", &[&repo])
                .map_err(be)?;
            out.insert("settings".to_string(), n);
            let n = tx
                .execute("DELETE FROM package WHERE repo = $1", &[&repo])
                .map_err(be)?;
            out.insert("packages".to_string(), n);
            tx.commit().map_err(be)?;
            Ok(out)
        })
    }

    fn delete_ref(&self, repo: &str, ref_name: &str) -> Result<bool> {
        let r = self.repo_id(repo);
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let n = tx
                .execute(
                    "DELETE FROM ref_pointer WHERE repo_id = $1::text::uuid AND ref_name = $2",
                    &[&r, &ref_name],
                )
                .map_err(be)?;
            tx.execute(
                "DELETE FROM ref_history WHERE repo_id = $1::text::uuid AND ref_name = $2",
                &[&r, &ref_name],
            )
            .map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(n > 0)
        })
    }

    fn put_artefact(&self, a: &cerag_catalog::Artefact) -> Result<bool> {
        let doc = serde_json::to_string(a).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
        let (kind, number, updated) = (a.kind.as_str(), a.number as i64, a.updated_at as i64);
        let text = a.search_text();
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let r = self.ensure_repo(&mut tx, &a.repo)?;
            // Newer or equal versions replace; an older one delivered late changes nothing (INC-002).
            let n = tx
                .execute(
                    "INSERT INTO artefact (repo_id, kind, number, updated_at, doc, search)
                     VALUES ($1::text::uuid, $2, $3, $4, $5::text::jsonb,
                             setweight(to_tsvector('simple', $6), 'A') || setweight(to_tsvector('simple', $7), 'B'))
                     ON CONFLICT (repo_id, kind, number) DO UPDATE
                     SET updated_at = excluded.updated_at, doc = excluded.doc, search = excluded.search
                     WHERE artefact.updated_at <= excluded.updated_at",
                    &[&r, &kind, &number, &updated, &doc, &a.title, &text],
                )
                .map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(n > 0)
        })
    }

    fn artefact(
        &self,
        repo: &str,
        kind: cerag_catalog::ArtefactKind,
        number: u64,
    ) -> Result<Option<cerag_catalog::Artefact>> {
        let r = self.repo_id(repo);
        self.with(|c| {
            c.query_opt(
                "SELECT doc::text FROM artefact WHERE repo_id = $1::text::uuid AND kind = $2 AND number = $3",
                &[&r, &kind.as_str(), &(number as i64)],
            )
            .map_err(be)?
            .map(|row| {
                let doc: String = row.get(0);
                serde_json::from_str(&doc).map_err(|e| CatalogError::Corrupt(e.to_string()))
            })
            .transpose()
        })
    }

    fn search_artefacts(
        &self,
        repo: &str,
        q: &cerag_catalog::ArtefactQuery,
    ) -> Result<Vec<(cerag_catalog::Artefact, f64)>> {
        let r = self.repo_id(repo);
        let words: Vec<String> = q
            .text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .filter(|w| !w.is_empty())
            .take(16)
            .map(str::to_lowercase)
            .collect();
        let rows = self.with(|c| {
            if words.is_empty() {
                c.query(
                    "SELECT doc::text, updated_at::float8 FROM artefact WHERE repo_id = $1::text::uuid
                     ORDER BY updated_at DESC, number DESC LIMIT 500",
                    &[&r],
                )
            } else {
                // plainto_tsquery ANDs plain words; operators in user text are inert.
                c.query(
                    "SELECT doc::text, ts_rank(search, q)::float8 FROM artefact, plainto_tsquery('simple', $2) q
                     WHERE repo_id = $1::text::uuid AND search @@ q ORDER BY 2 DESC, number DESC LIMIT 500",
                    &[&r, &words.join(" ")],
                )
            }
            .map_err(be)
        })?;
        let mut out = Vec::new();
        for row in rows {
            let doc: String = row.get(0);
            let a: cerag_catalog::Artefact =
                serde_json::from_str(&doc).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
            if q.admits(&a) {
                out.push((a, row.get::<_, f64>(1)));
                if out.len() >= q.limit.max(1) {
                    break;
                }
            }
        }
        Ok(out)
    }

    fn pin(&self, generation: &str, reason: &str) -> Result<()> {
        let rec = self
            .generation(generation)?
            .ok_or_else(|| CatalogError::NotFound(format!("generation `{generation}`")))?;
        let r = self.repo_id(&rec.repo);
        self.with(|c| {
            c.execute(
                "INSERT INTO gc_root (repo_id, generation_id, reason) VALUES ($1::text::uuid, $2, $3)
                 ON CONFLICT (repo_id, generation_id) DO UPDATE SET reason = excluded.reason",
                &[&r, &generation, &reason],
            )
            .map_err(be)?;
            Ok(())
        })
    }

    fn unpin(&self, generation: &str) -> Result<()> {
        let t = self.tenant.clone();
        self.with(|c| {
            c.execute(
                "DELETE FROM gc_root WHERE generation_id = $2 AND repo_id IN (SELECT id FROM repository WHERE tenant_id = $1::text::uuid)",
                &[&t, &generation],
            )
            .map_err(be)?;
            Ok(())
        })
    }

    fn retained(&self, keep: usize) -> Result<BTreeSet<String>> {
        let t = self.tenant.clone();
        self.with(|c| {
            let mut out = BTreeSet::new();
            for row in c
                .query(
                    "SELECT p.generation_id FROM ref_pointer p JOIN repository r ON r.id = p.repo_id WHERE r.tenant_id = $1::text::uuid
                     UNION SELECT g.generation_id FROM gc_root g JOIN repository r ON r.id = g.repo_id WHERE r.tenant_id = $1::text::uuid",
                    &[&t],
                )
                .map_err(be)?
            {
                out.insert(row.get::<_, String>(0));
            }
            let rows = c
                .query(
                    "SELECT h.repo_id::text, h.ref_name, h.to_gen FROM ref_history h JOIN repository r ON r.id = h.repo_id
                     WHERE r.tenant_id = $1::text::uuid ORDER BY h.repo_id, h.ref_name, h.seq DESC",
                    &[&t],
                )
                .map_err(be)?;
            let mut seen: std::collections::HashMap<(String, String), BTreeSet<String>> = Default::default();
            for row in rows {
                let k = (row.get::<_, String>(0), row.get::<_, String>(1));
                let s = seen.entry(k).or_default();
                if s.len() < keep {
                    s.insert(row.get(2));
                }
            }
            for s in seen.into_values() {
                out.extend(s);
            }
            Ok(out)
        })
    }

    fn forget_except(&self, keep: &BTreeSet<String>) -> Result<Vec<String>> {
        let t = self.tenant.clone();
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let rows = tx
                .query(
                    "SELECT g.repo_id::text, g.id FROM generation g JOIN repository r ON r.id = g.repo_id
                     WHERE r.tenant_id = $1::text::uuid ORDER BY g.id",
                    &[&t],
                )
                .map_err(be)?;
            let mut gone = Vec::new();
            for row in rows {
                let (repo_id, id): (String, String) = (row.get(0), row.get(1));
                if keep.contains(&id) {
                    continue;
                }
                tx.execute(
                    "DELETE FROM ref_history WHERE repo_id = $1::text::uuid AND to_gen = $2",
                    &[&repo_id, &id],
                )
                .map_err(be)?;
                tx.execute(
                    "UPDATE ref_history SET from_gen = NULL WHERE repo_id = $1::text::uuid AND from_gen = $2",
                    &[&repo_id, &id],
                )
                .map_err(be)?;
                tx.execute(
                    "DELETE FROM generation WHERE repo_id = $1::text::uuid AND id = $2",
                    &[&repo_id, &id],
                )
                .map_err(be)?;
                gone.push(id);
            }
            tx.commit().map_err(be)?;
            Ok(gone)
        })
    }

    fn export(&self) -> Result<Dump> {
        let t = self.tenant.clone();
        self.with(|c| {
            let mut generations = Vec::new();
            for row in c
                .query(
                    "SELECT g.record::text FROM generation g JOIN repository r ON r.id = g.repo_id
                     WHERE r.tenant_id = $1::text::uuid ORDER BY g.id",
                    &[&t],
                )
                .map_err(be)?
            {
                let json: String = row.get(0);
                generations.push(serde_json::from_str(&json).map_err(|e| CatalogError::Corrupt(e.to_string()))?);
            }
            let refs = c
                .query(
                    "SELECT r.catalog_name, p.ref_name, p.generation_id, p.version FROM ref_pointer p JOIN repository r ON r.id = p.repo_id
                     WHERE r.tenant_id = $1::text::uuid ORDER BY r.catalog_name, p.ref_name",
                    &[&t],
                )
                .map_err(be)?
                .iter()
                .map(|row| DumpRef {
                    repo: row.get(0),
                    ref_name: row.get(1),
                    generation: row.get(2),
                    version: row.get(3),
                })
                .collect();
            let history = c
                .query(
                    "SELECT r.catalog_name, h.ref_name, h.from_gen, h.to_gen, h.reason, h.at_unix FROM ref_history h
                     JOIN repository r ON r.id = h.repo_id WHERE r.tenant_id = $1::text::uuid ORDER BY h.seq",
                    &[&t],
                )
                .map_err(be)?
                .iter()
                .map(|row| DumpMove {
                    repo: row.get(0),
                    ref_name: row.get(1),
                    from: row.get(2),
                    to: row.get(3),
                    reason: row.get(4),
                    at: row.get::<_, i64>(5) as u64,
                })
                .collect();
            let observations = c
                .query(
                    "SELECT r.catalog_name, o.ref_name, o.commit_sha, o.observed_at FROM ref_observation o
                     JOIN repository r ON r.id = o.repo_id WHERE r.tenant_id = $1::text::uuid ORDER BY o.seq",
                    &[&t],
                )
                .map_err(be)?
                .iter()
                .map(|row| DumpObservation {
                    repo: row.get(0),
                    ref_name: row.get(1),
                    commit: row.get(2),
                    at: row.get::<_, i64>(3) as u64,
                })
                .collect();
            let pins = c
                .query(
                    "SELECT g.generation_id, g.reason FROM gc_root g JOIN repository r ON r.id = g.repo_id
                     WHERE r.tenant_id = $1::text::uuid ORDER BY g.generation_id",
                    &[&t],
                )
                .map_err(be)?
                .iter()
                .map(|row| (row.get(0), row.get(1)))
                .collect();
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

    fn import(&self, dump: &Dump) -> Result<()> {
        dump.verify()?;
        let t = self.tenant.clone();
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let n: i64 = tx
                .query_one(
                    "SELECT COUNT(*) FROM generation g JOIN repository r ON r.id = g.repo_id WHERE r.tenant_id = $1::text::uuid",
                    &[&t],
                )
                .map_err(be)?
                .get(0);
            if n > 0 {
                return Err(CatalogError::Corrupt("a dump is restored only into an empty catalogue".into()));
            }
            let repo_of: std::collections::HashMap<&str, &str> =
                dump.generations.iter().map(|g| (g.id.as_str(), g.repo.as_str())).collect();
            for g in &dump.generations {
                let r = self.ensure_repo(&mut tx, &g.repo)?;
                Self::insert(&mut tx, &r, g)?;
            }
            for p in &dump.refs {
                let r = self.ensure_repo(&mut tx, &p.repo)?;
                tx.execute(
                    "INSERT INTO ref_pointer (repo_id, ref_name, generation_id, version) VALUES ($1::text::uuid, $2, $3, $4)",
                    &[&r, &p.ref_name, &p.generation, &p.version],
                )
                .map_err(be)?;
            }
            for h in &dump.history {
                let r = self.ensure_repo(&mut tx, &h.repo)?;
                tx.execute(
                    "INSERT INTO ref_history (repo_id, ref_name, from_gen, to_gen, reason, at_unix) VALUES ($1::text::uuid, $2, $3, $4, $5, $6)",
                    &[&r, &h.ref_name, &h.from, &h.to, &h.reason, &(h.at as i64)],
                )
                .map_err(be)?;
            }
            for o in &dump.observations {
                let r = self.ensure_repo(&mut tx, &o.repo)?;
                tx.execute(
                    "INSERT INTO ref_observation (repo_id, ref_name, commit_sha, observed_at) VALUES ($1::text::uuid, $2, $3, $4)",
                    &[&r, &o.ref_name, &o.commit, &(o.at as i64)],
                )
                .map_err(be)?;
            }
            for (g, reason) in &dump.pins {
                let repo = repo_of.get(g.as_str()).copied().unwrap_or_default();
                let r = self.repo_id(repo);
                tx.execute(
                    "INSERT INTO gc_root (repo_id, generation_id, reason) VALUES ($1::text::uuid, $2, $3)",
                    &[&r, &g, &reason],
                )
                .map_err(be)?;
            }
            tx.commit().map_err(be)
        })
    }
}

#[cfg(test)]
mod tls_tests {
    use super::split_root_cert;

    #[test]
    fn sslrootcert_is_split_from_both_forms() {
        assert_eq!(
            split_root_cert("host=db user=u sslrootcert=/ca.pem sslmode=require"),
            (
                "host=db user=u sslmode=require".to_string(),
                Some("/ca.pem".to_string())
            )
        );
        assert_eq!(
            split_root_cert("postgres://u@db/x?sslmode=require&sslrootcert=/ca.pem"),
            (
                "postgres://u@db/x?sslmode=require".to_string(),
                Some("/ca.pem".to_string())
            )
        );
        assert_eq!(
            split_root_cert("postgres://u@db/x?sslrootcert=/ca.pem"),
            ("postgres://u@db/x".to_string(), Some("/ca.pem".to_string()))
        );
        assert_eq!(
            split_root_cert("host=localhost"),
            ("host=localhost".to_string(), None)
        );
    }

    #[test]
    fn plaintext_to_a_remote_host_is_refused() {
        let Err(e) = super::client("host=db.example.com user=u sslmode=disable") else {
            panic!("connected without TLS");
        };
        assert!(e.to_string().contains("sslmode=disable"), "{e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_names() {
        let a = uuid_of(&["tenant", "acme"]);
        assert_eq!(a.len(), 36);
        assert_eq!(a, uuid_of(&["tenant", "acme"]));
        assert_ne!(a, uuid_of(&["tenant", "acme2"]));
        assert_eq!(
            split_name("github.com/acme/payments"),
            ("github.com".into(), "acme".into(), "payments".into())
        );
        assert_eq!(
            split_name("local:/x/y"),
            (String::new(), String::new(), "local:/x/y".into())
        );
        assert!(MIGRATIONS.windows(2).all(|w| w[0].0 < w[1].0));
    }
}

fn se(e: impl std::fmt::Display) -> cerag_authz::StoreError {
    cerag_authz::StoreError(e.to_string())
}

impl cerag_authz::AuthzStore for PgCatalog {
    fn put_access(&self, a: &cerag_authz::RepoAccess) -> std::result::Result<(), cerag_authz::StoreError> {
        let readers: Vec<String> = a.readers.iter().map(|l| l.to_ascii_lowercase()).collect();
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            tx.execute(
                "INSERT INTO repo_access (repo, host, owner, visibility, synced_at) VALUES ($1, $2, $3, $4, $5)
                 ON CONFLICT (repo) DO UPDATE SET host = $2, owner = $3, visibility = $4, synced_at = $5",
                &[&a.repo, &a.host, &a.owner, &a.visibility.as_str(), &(a.synced_at as i64)],
            )
            .map_err(be)?;
            tx.execute("DELETE FROM repo_reader WHERE repo = $1", &[&a.repo])
                .map_err(be)?;
            tx.execute(
                "INSERT INTO repo_reader (repo, login) SELECT $1, unnest($2::text[]) ON CONFLICT DO NOTHING",
                &[&a.repo, &readers],
            )
            .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)
        })
        .map_err(se)
    }

    fn access(
        &self,
        repo: &str,
    ) -> std::result::Result<Option<cerag_authz::RepoAccess>, cerag_authz::StoreError> {
        self.with(|c| {
            let Some(row) = c
                .query_opt(
                    "SELECT host, owner, visibility, synced_at FROM repo_access WHERE repo = $1",
                    &[&repo],
                )
                .map_err(be)?
            else {
                return Ok(None);
            };
            let readers = c
                .query("SELECT login FROM repo_reader WHERE repo = $1", &[&repo])
                .map_err(be)?
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect();
            let vis: String = row.get(2);
            let synced: i64 = row.get(3);
            Ok(Some(cerag_authz::RepoAccess {
                repo: repo.to_string(),
                host: row.get(0),
                owner: row.get(1),
                visibility: cerag_authz::Visibility::parse(&vis),
                readers,
                synced_at: synced as u64,
            }))
        })
        .map_err(se)
    }

    fn remove_access(&self, repo: &str) -> std::result::Result<bool, cerag_authz::StoreError> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let n = tx
                .execute("DELETE FROM repo_access WHERE repo = $1", &[&repo])
                .map_err(be)?;
            tx.execute("DELETE FROM repo_path_rules WHERE repo = $1", &[&repo])
                .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(n > 0)
        })
        .map_err(se)
    }

    fn repos_of_owner(
        &self,
        host: &str,
        owner: &str,
    ) -> std::result::Result<Vec<String>, cerag_authz::StoreError> {
        self.with(|c| {
            Ok(c.query(
                "SELECT repo FROM repo_access WHERE host = $1 AND lower(owner) = lower($2) ORDER BY repo",
                &[&host, &owner],
            )
            .map_err(be)?
            .iter()
            .map(|r| r.get(0))
            .collect())
        })
        .map_err(se)
    }

    fn mirrored(&self) -> std::result::Result<Vec<String>, cerag_authz::StoreError> {
        self.with(|c| {
            Ok(c.query("SELECT repo FROM repo_access ORDER BY repo", &[])
                .map_err(be)?
                .iter()
                .map(|r| r.get(0))
                .collect())
        })
        .map_err(se)
    }

    fn readable(
        &self,
        logins: &std::collections::BTreeMap<String, String>,
    ) -> std::result::Result<std::collections::BTreeSet<String>, cerag_authz::StoreError> {
        let hosts: Vec<String> = logins.keys().cloned().collect();
        let names: Vec<String> = logins.values().map(|l| l.to_ascii_lowercase()).collect();
        self.with(|c| {
            Ok(c.query(
                "SELECT repo FROM repo_access WHERE visibility = 'public'
                 UNION SELECT repo FROM repo_access WHERE visibility = 'authenticated' AND host = ANY($1)
                 UNION SELECT a.repo FROM repo_access a
                   JOIN repo_reader r ON r.repo = a.repo
                   JOIN unnest($1::text[], $2::text[]) AS l(host, login) ON l.host = a.host AND l.login = r.login
                   WHERE a.visibility = 'private'",
                &[&hosts, &names],
            )
            .map_err(be)?
            .iter()
            .map(|r| r.get(0))
            .collect())
        })
        .map_err(se)
    }

    fn epoch(&self) -> std::result::Result<u64, cerag_authz::StoreError> {
        self.with(|c| {
            let row = c
                .query_one("SELECT last_value, is_called FROM access_epoch", &[])
                .map_err(be)?;
            let v: i64 = row.get(0);
            let called: bool = row.get(1);
            Ok(if called { v as u64 } else { 0 })
        })
        .map_err(se)
    }

    fn put_grant(&self, g: &cerag_authz::Grant) -> std::result::Result<(), cerag_authz::StoreError> {
        let repos = serde_json::to_string(&g.repos).map_err(se)?;
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            tx.execute(
                "INSERT INTO breakglass_grant (id, operator, repos, reason, granted_by, expires_at)
                 VALUES ($1, $2, $3::text::jsonb, $4, $5, $6)
                 ON CONFLICT (id) DO UPDATE SET repos = $3::text::jsonb, expires_at = $6",
                &[
                    &g.id,
                    &g.operator,
                    &repos,
                    &g.reason,
                    &g.granted_by,
                    &(g.expires_at as i64),
                ],
            )
            .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)
        })
        .map_err(se)
    }

    fn grants(&self, now: u64) -> std::result::Result<Vec<cerag_authz::Grant>, cerag_authz::StoreError> {
        self.with(|c| {
            let rows = c
                .query(
                    "SELECT id, operator, repos::text, reason, granted_by, expires_at FROM breakglass_grant
                     WHERE expires_at > $1 ORDER BY id",
                    &[&(now as i64)],
                )
                .map_err(be)?;
            Ok(rows
                .iter()
                .map(|r| {
                    let repos: String = r.get(2);
                    let exp: i64 = r.get(5);
                    cerag_authz::Grant {
                        id: r.get(0),
                        operator: r.get(1),
                        repos: serde_json::from_str(&repos).unwrap_or_default(),
                        reason: r.get(3),
                        granted_by: r.get(4),
                        expires_at: exp as u64,
                    }
                })
                .collect())
        })
        .map_err(se)
    }

    fn revoke_grant(&self, id: &str) -> std::result::Result<bool, cerag_authz::StoreError> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let n = tx
                .execute("DELETE FROM breakglass_grant WHERE id = $1", &[&id])
                .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(n > 0)
        })
        .map_err(se)
    }
    fn put_path_rules(
        &self,
        rules: &cerag_authz::PathRules,
    ) -> std::result::Result<(), cerag_authz::StoreError> {
        let rules = rules
            .clone()
            .validated()
            .map_err(|e| cerag_authz::StoreError(e.0))?;
        let json = serde_json::to_string(&rules.rules).map_err(se)?;
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            tx.execute(
                "INSERT INTO repo_path_rules (repo, rules, source, synced_at) VALUES ($1, $2::text::jsonb, $3, $4)
                 ON CONFLICT (repo) DO UPDATE SET rules = $2::text::jsonb, source = $3, synced_at = $4",
                &[&rules.repo, &json, &rules.source, &(rules.synced_at as i64)],
            )
            .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)
        })
        .map_err(se)
    }

    fn path_rules(&self) -> std::result::Result<Vec<cerag_authz::PathRules>, cerag_authz::StoreError> {
        self.with(|c| {
            let rows = c
                .query(
                    "SELECT repo, rules::text, source, synced_at FROM repo_path_rules ORDER BY repo",
                    &[],
                )
                .map_err(be)?;
            rows.iter()
                .map(|r| {
                    let rules: String = r.get(1);
                    let synced: i64 = r.get(3);
                    Ok(cerag_authz::PathRules {
                        repo: r.get(0),
                        rules: serde_json::from_str(&rules)
                            .map_err(|e| CatalogError::Backend(e.to_string()))?,
                        source: r.get(2),
                        synced_at: synced.max(0) as u64,
                    })
                })
                .collect()
        })
        .map_err(se)
    }

    fn remove_path_rules(&self, repo: &str) -> std::result::Result<bool, cerag_authz::StoreError> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            let n = tx
                .execute("DELETE FROM repo_path_rules WHERE repo = $1", &[&repo])
                .map_err(be)?;
            tx.execute("SELECT nextval('access_epoch')", &[]).map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(n > 0)
        })
        .map_err(se)
    }
}

impl cerag_authz::AuditLog for PgCatalog {
    /// Appends under an advisory lock, so concurrent writers extend one chain.
    fn append(
        &self,
        event: cerag_authz::AuditEvent,
    ) -> std::result::Result<cerag_authz::AuditRecord, String> {
        self.with(|c| {
            let mut tx = c.transaction().map_err(be)?;
            tx.execute("SELECT pg_advisory_xact_lock(7300002)", &[])
                .map_err(be)?;
            let last: Option<cerag_authz::AuditRecord> = tx
                .query_opt(
                    "SELECT record::text FROM audit_log ORDER BY seq DESC LIMIT 1",
                    &[],
                )
                .map_err(be)?
                .and_then(|r| serde_json::from_str(&r.get::<_, String>(0)).ok());
            let r =
                cerag_authz::audit::chain(last.as_ref(), &self.tenant, cerag_authz::audit::now_ms(), event);
            let json = serde_json::to_string(&r).map_err(|e| CatalogError::Corrupt(e.to_string()))?;
            tx.execute(
                "INSERT INTO audit_log (seq, at_ms, record, hash) VALUES ($1, $2, $3::text::jsonb, $4)",
                &[&(r.seq as i64), &(r.at_ms as i64), &json, &r.hash],
            )
            .map_err(be)?;
            tx.commit().map_err(be)?;
            Ok(r)
        })
        .map_err(|e| e.to_string())
    }

    fn read(&self, after: u64, limit: usize) -> std::result::Result<Vec<cerag_authz::AuditRecord>, String> {
        self.with(|c| {
            let rows = c
                .query(
                    "SELECT record::text FROM audit_log WHERE seq > $1 ORDER BY seq LIMIT $2",
                    &[&(after as i64), &(limit.min(i64::MAX as usize) as i64)],
                )
                .map_err(be)?;
            rows.iter()
                .map(|r| {
                    serde_json::from_str(&r.get::<_, String>(0))
                        .map_err(|e| CatalogError::Corrupt(e.to_string()))
                })
                .collect()
        })
        .map_err(|e| e.to_string())
    }
}
