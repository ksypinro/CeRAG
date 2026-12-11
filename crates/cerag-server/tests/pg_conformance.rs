//! The catalogue conformance suite on Postgres (BP-22), and the same storage tests against MinIO.
//!
//! These need live services: set `CERAG_TEST_POSTGRES` to a connection string
//! (`host=localhost port=5432 user=cerag password=cerag dbname=cerag`) and `CERAG_TEST_S3` to
//! `endpoint,access,secret,bucket` (`http://localhost:9000,cerag,cerag-secret,cerag`). Without them the
//! tests print why and pass. `deploy/compose/compose.yaml` starts both. With TLS
//! (`deploy/compose/dev-certs.sh`), add `sslmode=require sslrootcert=CA` to the Postgres string, use
//! `https://` for MinIO, and set `CERAG_TEST_CA` to the authority's PEM file.

mod support;

use cerag_catalog::CatalogStore;
use cerag_catalog::store::conformance;
use cerag_server::pg::{PgCatalog, Tenant};

fn url() -> Option<String> {
    match std::env::var("CERAG_TEST_POSTGRES") {
        Ok(u) if !u.is_empty() => Some(u),
        _ => {
            eprintln!("skipped: set CERAG_TEST_POSTGRES to run against Postgres");
            None
        }
    }
}

/// A catalogue for a tenant of its own, so tests can share one database.
fn fresh(test: &str) -> Option<PgCatalog> {
    let url = url()?;
    let name = format!(
        "{test}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let c = PgCatalog::connect(
        &url,
        &Tenant {
            name,
            kms_key_ref: "kek-test".into(),
            region: "local".into(),
        },
    )
    .unwrap();
    Some(c)
}

#[test]
fn pg_publish_and_resolve() {
    let Some(c) = fresh("publish") else { return };
    conformance::publish_and_resolve(&c);
    c.purge().unwrap();
}

/// Leave a representative tenant in the disposable BP-50 database for the WAL restore drill.
#[test]
#[ignore = "BP-50 runner drops the disposable database after recovery"]
fn seed_bp50_recovery_catalogue() {
    let c = fresh("bp50-recovery").expect("BP-50 requires its disposable Postgres instance");
    conformance::publish_and_resolve(&c);
    eprintln!("BP-50 recovery schema: {}", c.schema());
}

#[test]
fn pg_rollback_is_a_pointer_move_under_a_second() {
    let Some(c) = fresh("rollback") else { return };
    conformance::rollback(&c);
    // Timed: a rollback with history in place.
    let g1 = conformance::record("t", "a", "x", 1);
    let g2 = conformance::record("t", "b", "x", 2);
    c.publish(&g1, "main", None).unwrap();
    c.publish(&g2, "main", Some(1)).unwrap();
    let t = std::time::Instant::now();
    c.rollback("t", "main", None).unwrap();
    let took = t.elapsed();
    eprintln!("postgres rollback: {took:?}");
    assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    c.purge().unwrap();
}

#[test]
fn pg_refs_observations_and_artefacts() {
    let Some(c) = fresh("artefacts") else { return };
    conformance::refs_observations_and_artefacts(&c);
    c.purge().unwrap();
}

#[test]
fn pg_retention() {
    let Some(c) = fresh("retention") else { return };
    conformance::retention(&c);
    c.purge().unwrap();
}

#[test]
fn pg_concurrent_publish() {
    let Some(c) = fresh("concurrent") else { return };
    conformance::concurrent_publish(&c, 8, 25);
    c.purge().unwrap();
}

#[test]
fn pg_backup_and_restore_across_backends() {
    let Some(src) = fresh("backup-src") else { return };
    let Some(dst) = fresh("backup-dst") else { return };
    conformance::backup_and_restore(&src, &dst);
    // A SQLite catalogue restores into Postgres and back: one dump format for both.
    let lite = cerag_catalog::Catalog::in_memory().unwrap();
    lite.import(&dst.export().unwrap()).unwrap();
    assert_eq!(lite.export().unwrap(), dst.export().unwrap());
    src.purge().unwrap();
    dst.purge().unwrap();
}

#[test]
fn pg_tenants_are_isolated() {
    let Some(a) = fresh("tenant-a") else { return };
    let Some(b) = fresh("tenant-b") else { return };
    let g = conformance::record("shared/name", "c1", "x", 1);
    a.publish(&g, "HEAD", None).unwrap();
    assert_eq!(b.resolve("shared/name", "HEAD").unwrap(), None);
    assert!(b.generation(&g.id).unwrap().is_none());
    // The same generation in both tenants is two rows, not a conflict.
    b.publish(&g, "HEAD", None).unwrap();
    a.purge().unwrap();
    assert!(b.generation(&g.id).unwrap().is_some());
    b.purge().unwrap();
}

#[test]
fn pg_connections_use_verified_tls() {
    let (Some(url), Some(_)) = (url(), std::env::var_os("CERAG_TEST_CA")) else {
        eprintln!("skipped: set CERAG_TEST_CA (and sslrootcert in CERAG_TEST_POSTGRES) to test TLS");
        return;
    };
    let mut c = cerag_server::pg::client(&url).unwrap();
    assert!(
        cerag_server::pg::uses_tls(&mut c).unwrap(),
        "the connection is not encrypted"
    );
    // Without the development authority, the server's certificate does not verify.
    let bare: Vec<&str> = url
        .split_whitespace()
        .filter(|kv| !kv.starts_with("sslrootcert=") && !kv.starts_with("sslmode="))
        .collect();
    let untrusted = format!("{} sslmode=require", bare.join(" "));
    assert!(cerag_server::pg::client(&untrusted).is_err());
    let catalog = fresh("tls").unwrap();
    assert!(catalog.uses_tls().unwrap());
    catalog.purge().unwrap();
}

#[test]
fn migrations_are_idempotent() {
    let Some(url) = url() else { return };
    let mut c = cerag_server::pg::client(&url).unwrap();
    let v = cerag_server::pg::migrate(&mut c).unwrap();
    assert_eq!(cerag_server::pg::migrate(&mut c).unwrap(), v);
}

/// MinIO's configuration from `CERAG_TEST_S3`, if set.
fn minio() -> Option<cerag_server::s3::S3Config> {
    let spec = std::env::var("CERAG_TEST_S3").ok().filter(|s| !s.is_empty())?;
    let p: Vec<&str> = spec.split(',').collect();
    assert_eq!(p.len(), 4, "CERAG_TEST_S3 is endpoint,access,secret,bucket");
    Some(cerag_server::s3::S3Config {
        endpoint: p[0].into(),
        region: "us-east-1".into(),
        bucket: p[3].into(),
        access_key: p[1].into(),
        secret_key: p[2].into(),
        ca_file: std::env::var_os("CERAG_TEST_CA").map(Into::into),
        ..Default::default()
    })
}

#[test]
fn minio_round_trip() {
    let Some(cfg) = minio() else {
        eprintln!("skipped: set CERAG_TEST_S3 to endpoint,access,secret,bucket to run against MinIO");
        return;
    };
    if cfg.endpoint.starts_with("https://") {
        // TLS: without the development authority, MinIO's certificate does not verify.
        let mut untrusted = cfg.clone();
        untrusted.ca_file = None;
        assert!(
            cerag_server::s3::S3::new(untrusted)
                .unwrap()
                .ensure_bucket()
                .is_err()
        );
        eprintln!("MinIO over TLS");
    }
    let s3 = cerag_server::s3::S3::new(cfg).unwrap();
    s3.ensure_bucket().unwrap();
    let store = cerag_server::s3::S3Store::new(s3, &format!("test-{}", std::process::id()));
    use cerag_cas::SegmentStore;
    // More keys than MinIO's 1,000-key page, so listing follows continuation tokens.
    let keys: Vec<_> = (0..1_205u32)
        .map(|i| cerag_cas::SegmentKey::of_content("minio", &i.to_le_bytes()))
        .collect();
    for (i, k) in keys.iter().enumerate() {
        store.put(k, &i).unwrap();
    }
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(store.get::<usize>(k).unwrap(), Some(i));
    }
    assert_eq!(store.list().unwrap().len(), keys.len());
    for k in &keys {
        store.delete(k).unwrap();
    }
    assert!(store.list().unwrap().is_empty());
}

/// The server path end to end: a repository indexed with the Postgres catalogue and encrypted object
/// storage (MinIO when `CERAG_TEST_S3` is set, else the in-process server), rolled back, and
/// garbage-collected.
#[test]
fn pg_index_into_object_storage() {
    use cerag_cas::SegmentStore;
    use cerag_server::cache::CachedStore;
    use cerag_server::crypt::{DataKey, EncryptedStore, FileKeys, LocalKms};
    use cerag_server::s3::{S3, S3Store};
    let Some(catalog) = fresh("index") else { return };
    let fake = support::fake_s3();
    let on_minio = minio();
    eprintln!(
        "object storage: {}",
        if on_minio.is_some() { "MinIO" } else { "in-process" }
    );
    let dir = tempfile::tempdir().unwrap();
    let r = support::repo(&dir.path().join("src"));
    let s3 = S3::new(on_minio.unwrap_or_else(|| fake.config.clone())).unwrap();
    s3.ensure_bucket().unwrap();
    let cached = CachedStore::new(
        S3Store::new(s3, catalog.tenant_id()),
        dir.path().join("cache"),
        64 << 20,
    )
    .unwrap();
    let key = DataKey::load_or_create(
        &LocalKms::new(dir.path().join("kms")),
        "kek-test",
        catalog.tenant_id(),
        &FileKeys(dir.path().join("wrapped")),
    )
    .unwrap();
    let store = EncryptedStore::new(cached, key);
    let first = cerag_catalog::ingest_into(
        &r,
        &store,
        &catalog,
        &support::opts("github.com/acme/shop", "HEAD~1"),
    )
    .unwrap();
    let second = cerag_catalog::ingest_into(
        &r,
        &store,
        &catalog,
        &support::opts("github.com/acme/shop", "HEAD"),
    )
    .unwrap();
    assert!(second.moved);
    // Indexing the same commit again publishes nothing new.
    let again = cerag_catalog::ingest_into(
        &r,
        &store,
        &catalog,
        &support::opts("github.com/acme/shop", "HEAD"),
    )
    .unwrap();
    assert!(!again.moved);
    let head = catalog.resolve("github.com/acme/shop", "HEAD").unwrap().unwrap();
    let g = catalog.generation(&head.generation).unwrap().unwrap();
    assert_eq!(
        cerag_catalog::manifest::files(&store, &g.root().unwrap())
            .unwrap()
            .len(),
        2
    );
    let t = std::time::Instant::now();
    let back = catalog.rollback("github.com/acme/shop", "HEAD", None).unwrap();
    eprintln!("postgres rollback after indexing: {:?}", t.elapsed());
    assert_eq!(back.generation, first.generation.id);
    catalog
        .rollback("github.com/acme/shop", "HEAD", Some(&second.generation.id))
        .unwrap();
    let before = store.list().unwrap().len();
    let report = cerag_catalog::gc::collect(
        &catalog,
        &store,
        cerag_catalog::GcPolicy {
            keep: 1,
            grace: std::time::Duration::ZERO,
        },
    )
    .unwrap();
    assert_eq!(report.forgotten, vec![first.generation.id.clone()]);
    assert!(report.swept > 0 && store.list().unwrap().len() < before);
    assert_eq!(
        cerag_catalog::manifest::files(&store, &g.root().unwrap())
            .unwrap()
            .len(),
        2
    );
    catalog.purge().unwrap();
}

#[test]
fn pg_purge_repository() {
    let Some(c) = fresh("purge-repo") else { return };
    conformance::purge_repository(&c);
    c.purge().unwrap();
}

#[test]
fn pg_permissions_and_grants() {
    let Some(c) = fresh("acl") else { return };
    cerag_authz::acl::conformance::permissions_and_grants(&c);
    c.purge().unwrap();
}

#[test]
fn pg_audit_log_is_chained_and_append_only() {
    use cerag_authz::AuditLog;
    let Some(c) = fresh("audit") else { return };
    cerag_authz::audit::conformance::appends_chain(&c);
    // Concurrent writers extend one chain.
    let c = std::sync::Arc::new(c);
    let handles: Vec<_> = (0..4)
        .map(|i| {
            let c = c.clone();
            std::thread::spawn(move || {
                for j in 0..10 {
                    c.append(cerag_authz::AuditEvent {
                        actor: format!("user:t#{i}"),
                        action: "tool.call".into(),
                        outcome: "ok".into(),
                        detail: serde_json::json!({ "j": j }),
                        ..Default::default()
                    })
                    .unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    let all = c.read(0, usize::MAX).unwrap();
    assert_eq!(all.len(), 45);
    cerag_authz::audit::verify(&all, cerag_authz::audit::GENESIS).unwrap();
    // The table refuses changes and deletions, even to its owner.
    let url = url().unwrap();
    let mut raw = cerag_server::pg::client_in(&url, Some(c.schema())).unwrap();
    for sql in [
        "UPDATE audit_log SET hash = 'x' WHERE seq = 1",
        "DELETE FROM audit_log WHERE seq = 1",
        "TRUNCATE audit_log",
    ] {
        let e = raw.batch_execute(sql).unwrap_err();
        assert!(
            e.to_string().contains("append-only") || format!("{e:?}").contains("append-only"),
            "{sql}: {e:?}"
        );
    }
    drop(raw);
    // Purging the tenant drops the schema, log included (export first).
    c.purge().unwrap();
}

#[test]
fn pg_tenants_are_separate_schemas() {
    use cerag_authz::AuthzStore;
    let (Some(a), Some(b)) = (fresh("tenant-a"), fresh("tenant-b")) else {
        return;
    };
    assert_ne!(a.schema(), b.schema());
    let g = conformance::record("github.com/acme/shop", "c1", "x", 1);
    a.publish(&g, "HEAD", None).unwrap();
    a.put_access(&cerag_authz::RepoAccess {
        repo: "github.com/acme/shop".into(),
        host: "github.com".into(),
        owner: "acme".into(),
        visibility: cerag_authz::Visibility::Public,
        readers: Default::default(),
        synced_at: 1,
    })
    .unwrap();
    // The same repository name in the other tenant is a different, empty namespace.
    assert!(b.resolve("github.com/acme/shop", "HEAD").unwrap().is_none());
    assert!(b.access("github.com/acme/shop").unwrap().is_none());
    assert!(b.repos().unwrap().is_empty());
    // A connection for tenant B cannot even name tenant A's tables without its schema.
    let url = url().unwrap();
    let mut raw = cerag_server::pg::client_in(&url, Some(b.schema())).unwrap();
    let n: i64 = raw
        .query_one("SELECT count(*) FROM generation", &[])
        .unwrap()
        .get(0);
    assert_eq!(n, 0);
    let path: String = raw.query_one("SHOW search_path", &[]).unwrap().get(0);
    assert_eq!(path, b.schema());
    drop(raw);
    a.purge().unwrap();
    b.purge().unwrap();
    // Dropped: the schema is gone.
    let mut admin = cerag_server::pg::client(&url).unwrap();
    let left: i64 = admin
        .query_one(
            "SELECT count(*) FROM information_schema.schemata WHERE schema_name = $1",
            &[&a.schema()],
        )
        .unwrap()
        .get(0);
    assert_eq!(left, 0);
}

#[test]
fn pg_retention_removes_old_rows_and_keeps_each_refs_newest_history() {
    let Some(c) = fresh("retention") else { return };
    let g1 = conformance::record("r", "c1", "x", 1);
    let g2 = conformance::record("r", "c2", "x", 2);
    c.publish(&g1, "HEAD", None).unwrap();
    c.publish(&g2, "HEAD", Some(1)).unwrap();
    c.publish(&g1, "pull/9", None).unwrap();
    c.observe("r", "HEAD", "c2").unwrap();
    // Everything is "old" against a cutoff in the future.
    let future = (cerag_catalog::catalog::now() + 10) as i64;
    let removed = c
        .retention(Some(future), Some(future), Some(future), Some(future))
        .unwrap();
    assert!(removed["observations"] >= 1, "{removed:?}");
    assert!(
        c.resolve("r", "pull/9").unwrap().is_none(),
        "idle overlay removed"
    );
    assert!(
        c.resolve("r", "HEAD").unwrap().is_some(),
        "branches are never expired"
    );
    let h = c.history("r", "HEAD").unwrap();
    assert_eq!(h.len(), 1, "the newest history entry of each ref stays: {h:?}");
    // Nothing older than a cutoff in the past.
    let none = c.retention(Some(0), Some(0), Some(0), Some(0)).unwrap();
    assert!(none.values().all(|n| *n == 0), "{none:?}");
    c.purge().unwrap();
}

#[test]
fn pg_package_catalogue() {
    let Some(c) = fresh("packages") else { return };
    conformance::package_catalogue(&c);
    c.purge().unwrap();
}

#[test]
fn pg_observations_and_settings() {
    let Some(c) = fresh("settings") else { return };
    conformance::observations_and_settings(&c);
    c.purge().unwrap();
}

/// BP-25's exit criterion, measured locally: a faulty extractor's generations rolled back across a
/// whole tenant. Each repository has a good generation and then a bad one at `HEAD` and a branch.
#[test]
fn pg_rollback_across_a_tenant() {
    use cerag_catalog::migrate::{Selector, rollback};
    let Some(c) = fresh("tenant-rollback") else { return };
    let repos = 300;
    let setup = std::time::Instant::now();
    for i in 0..repos {
        let repo = format!("github.com/acme/r{i}");
        for r in ["HEAD", "refs/heads/release"] {
            let good = conformance::record(&repo, &format!("{r}-1"), "extractors-v1", 1);
            let bad = conformance::record(&repo, &format!("{r}-2"), "extractors-v2-bad", 2);
            c.publish(&good, r, None).unwrap();
            let v = c.resolve(&repo, r).unwrap().unwrap().version;
            c.publish(&bad, r, Some(v)).unwrap();
        }
    }
    eprintln!("set up {repos} repositories in {:?}", setup.elapsed());
    let sel = Selector::Extractor("extractors-v2-bad".into());
    let t = std::time::Instant::now();
    let plan = rollback(&c, &[], &sel, true).unwrap();
    let planned = t.elapsed();
    assert_eq!(plan.moves.len(), repos * 2);
    let t = std::time::Instant::now();
    let done = rollback(&c, &[], &sel, false).unwrap();
    let applied = t.elapsed();
    assert_eq!(done.moves.len(), repos * 2);
    assert!(done.conflicts.is_empty() && done.stuck.is_empty());
    for i in [0, repos / 2, repos - 1] {
        let repo = format!("github.com/acme/r{i}");
        let g = c
            .generation(&c.resolve(&repo, "HEAD").unwrap().unwrap().generation)
            .unwrap()
            .unwrap();
        assert_eq!(g.extractor_set, "extractors-v1");
    }
    eprintln!(
        "tenant rollback of {} refs in {repos} repositories: plan {planned:?}, apply {applied:?} (target 15 minutes)",
        repos * 2
    );
    assert!(applied < std::time::Duration::from_secs(900));
    c.purge().unwrap();
}
