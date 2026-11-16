//! The catalogue conformance suite on Postgres (BP-22), and the same storage tests against MinIO.
//!
//! These need live services: set `CERAG_TEST_POSTGRES` to a connection string
//! (`host=localhost port=5432 user=cerag password=cerag dbname=cerag`) and `CERAG_TEST_S3` to
//! `endpoint,access,secret,bucket` (`http://localhost:9000,minio,minio-secret,cerag`). Without them the
//! tests print why and pass. `deploy/compose/compose.yaml` starts both.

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
fn migrations_are_idempotent() {
    let Some(url) = url() else { return };
    let mut c = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let v = cerag_server::pg::migrate(&mut c).unwrap();
    assert_eq!(cerag_server::pg::migrate(&mut c).unwrap(), v);
}

#[test]
fn minio_round_trip() {
    let Ok(spec) = std::env::var("CERAG_TEST_S3") else {
        eprintln!("skipped: set CERAG_TEST_S3 to endpoint,access,secret,bucket to run against MinIO");
        return;
    };
    let p: Vec<&str> = spec.split(',').collect();
    assert_eq!(p.len(), 4, "CERAG_TEST_S3 is endpoint,access,secret,bucket");
    let s3 = cerag_server::s3::S3::new(cerag_server::s3::S3Config {
        endpoint: p[0].into(),
        region: "us-east-1".into(),
        bucket: p[3].into(),
        access_key: p[1].into(),
        secret_key: p[2].into(),
    })
    .unwrap();
    s3.ensure_bucket().unwrap();
    let store = cerag_server::s3::S3Store::new(s3, &format!("test-{}", std::process::id()));
    use cerag_cas::SegmentStore;
    let keys: Vec<_> = (0..5u32)
        .map(|i| cerag_cas::SegmentKey::of_content("minio", &i.to_le_bytes()))
        .collect();
    for (i, k) in keys.iter().enumerate() {
        store.put(k, &i).unwrap();
    }
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(store.get::<usize>(k).unwrap(), Some(i));
    }
    assert_eq!(store.list().unwrap().len(), 5);
    for k in &keys {
        store.delete(k).unwrap();
    }
    assert!(store.list().unwrap().is_empty());
}

/// The server path end to end: a repository indexed with the Postgres catalogue and encrypted object
/// storage, rolled back, and garbage-collected.
#[test]
fn pg_index_into_object_storage() {
    use cerag_cas::SegmentStore;
    use cerag_server::cache::CachedStore;
    use cerag_server::crypt::{DataKey, EncryptedStore, FileKeys, LocalKms};
    use cerag_server::s3::{S3, S3Store};
    let Some(catalog) = fresh("index") else { return };
    let fake = support::fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let r = support::repo(&dir.path().join("src"));
    let s3 = S3::new(fake.config.clone()).unwrap();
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
