//! Server storage end to end (BP-22): segments in S3-compatible object storage behind a verified local
//! cache, encrypted per tenant; an index built into it; the restore drill into a fresh environment;
//! requests in flight keep their generation; rollback is a pointer move.

mod support;

use cerag_cas::{SegmentKey, SegmentStore};
use cerag_catalog::{Catalog, CatalogStore, Dump, ingest_into, manifest};
use cerag_server::cache::CachedStore;
use cerag_server::crypt::{DataKey, EncryptedStore, FileKeys, LocalKms};
use cerag_server::s3::{S3, S3Store};
use std::path::Path;
use std::sync::atomic::Ordering;
use support::{fake_s3, opts, repo};

type Stack = EncryptedStore<CachedStore<S3Store>>;

/// A tenant's store: encrypted, over a cache, over object storage.
fn stack(fake: &support::FakeS3, tenant: &str, cache: &Path, keys: &Path) -> Stack {
    let s3 = S3::new(fake.config.clone()).unwrap();
    s3.ensure_bucket().unwrap();
    let origin = S3Store::new(s3, tenant);
    let cached = CachedStore::new(origin, cache, 64 << 20).unwrap();
    let kms = LocalKms::new(keys.join("kms"));
    let key = DataKey::load_or_create(&kms, "kek-1", tenant, &FileKeys(keys.join("wrapped"))).unwrap();
    EncryptedStore::new(cached, key)
}

#[test]
fn segments_round_trip_through_object_storage() {
    let fake = fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let s = stack(&fake, "acme", &dir.path().join("cache"), dir.path());
    let keys: Vec<SegmentKey> = (0..8u32)
        .map(|i| SegmentKey::of_content("t", &i.to_le_bytes()))
        .collect();
    for (i, k) in keys.iter().enumerate() {
        s.put(k, &format!("segment {i}")).unwrap();
    }
    for (i, k) in keys.iter().enumerate() {
        assert_eq!(s.get::<String>(k).unwrap(), Some(format!("segment {i}")));
    }
    // Listing pages through ListObjectsV2 (three keys a page here).
    let mut listed: Vec<SegmentKey> = s.list().unwrap().into_iter().map(|x| x.0).collect();
    listed.sort();
    let mut want = keys.clone();
    want.sort();
    assert_eq!(listed, want);
    s.delete(&keys[0]).unwrap();
    assert!(!s.inner().origin().contains(&keys[0]).unwrap());
    assert_eq!(s.get::<String>(&keys[0]).unwrap(), None);
    // Objects sit under the tenant's prefix, and none holds plaintext.
    let objs = fake.objects.lock().unwrap();
    let mut n = 0;
    for (k, (v, _)) in objs.iter().filter(|(k, _)| !k.ends_with('/')) {
        assert!(k.starts_with("cerag/tenants/acme/segments/"), "{k}");
        assert!(!v.windows(7).any(|w| w == b"segment"), "{k} holds plaintext");
        n += 1;
    }
    assert_eq!(n, 7);
    drop(objs);
    assert_eq!(fake.bad_signatures.load(Ordering::Relaxed), 0);
    // Another tenant cannot read acme's segments, even through the same bucket.
    let other = stack(&fake, "globex", &dir.path().join("cache-g"), dir.path());
    assert_eq!(other.get::<String>(&keys[1]).unwrap(), None, "a separate prefix");
}

#[test]
fn an_index_is_built_into_object_storage_and_restored_into_a_fresh_environment() {
    let fake = fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("src"));
    let store = stack(&fake, "acme", &dir.path().join("cache"), &dir.path().join("keys"));
    let catalog = Catalog::open(&dir.path().join("catalog.sqlite")).unwrap();
    let first = ingest_into(&r, &store, &catalog, &opts("github.com/acme/shop", "HEAD~1")).unwrap();
    let second = ingest_into(&r, &store, &catalog, &opts("github.com/acme/shop", "HEAD")).unwrap();
    assert!(second.moved);
    let files = |s: &Stack, c: &dyn CatalogStore| -> Vec<(String, String)> {
        let state = c.resolve("github.com/acme/shop", "HEAD").unwrap().unwrap();
        let g = c.generation(&state.generation).unwrap().unwrap();
        manifest::files(s, &g.root().unwrap())
            .unwrap()
            .into_iter()
            .map(|(p, rec)| (p, rec.blob_oid))
            .collect()
    };
    let before = files(&store, &catalog);
    assert_eq!(before.len(), 2);
    // The source text never reaches object storage in the clear.
    for (k, (v, _)) in fake.objects.lock().unwrap().iter() {
        assert!(!v.windows(10).any(|w| w == b"def helper"), "{k}");
    }
    assert_eq!(fake.bad_signatures.load(Ordering::Relaxed), 0);

    // Backup: the catalogue as a dump file. Object storage is the durable layer (versioned in
    // production), so segments are not copied.
    let dump_path = dir.path().join("backup.json");
    std::fs::write(
        &dump_path,
        serde_json::to_vec(&catalog.export().unwrap()).unwrap(),
    )
    .unwrap();
    drop(catalog);
    drop(store);

    // Restore drill: a fresh catalogue, an empty cache, the same object storage and KMS.
    let restore_started = std::time::Instant::now();
    let fresh_dir = tempfile::tempdir().unwrap();
    let restored = Catalog::open(&fresh_dir.path().join("catalog.sqlite")).unwrap();
    let dump: Dump = serde_json::from_slice(&std::fs::read(&dump_path).unwrap()).unwrap();
    restored.import(&dump).unwrap();
    let store2 = stack(
        &fake,
        "acme",
        &fresh_dir.path().join("cache"),
        &dir.path().join("keys"),
    );
    assert_eq!(
        files(&store2, &restored),
        before,
        "the restored environment serves the same generation"
    );
    assert!(
        store2.inner().stats.misses.load(Ordering::Relaxed) > 0,
        "read from object storage"
    );
    eprintln!(
        "catalogue restore through first verified read: {:?}",
        restore_started.elapsed()
    );

    // Rebuild into a separate empty segment store so the test must read Git and recreate segments.
    let rebuild_started = std::time::Instant::now();
    let rebuilt = Catalog::in_memory().unwrap();
    let empty_store = cerag_cas::MemoryStore::default();
    let rebuilt_head =
        ingest_into(&r, &empty_store, &rebuilt, &opts("github.com/acme/shop", "HEAD")).unwrap();
    assert_eq!(rebuilt_head.generation.commit, second.generation.commit);
    let rebuilt_files: Vec<_> = manifest::files(&empty_store, &rebuilt_head.generation.root().unwrap())
        .unwrap()
        .into_iter()
        .map(|(path, record)| (path, record.blob_oid))
        .collect();
    assert_eq!(rebuilt_files, before);
    eprintln!(
        "Git rebuild through manifest verification: {:?}",
        rebuild_started.elapsed()
    );
    // Rollback in the restored catalogue is a pointer move to the first generation.
    let t = std::time::Instant::now();
    let back = restored.rollback("github.com/acme/shop", "HEAD", None).unwrap();
    assert!(
        t.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(back.generation, first.generation.id);
    // The next index continues from the restored state.
    let again = ingest_into(&r, &store2, &restored, &opts("github.com/acme/shop", "HEAD")).unwrap();
    assert_eq!(
        again.generation.id, second.generation.id,
        "same content, same generation"
    );
}

#[test]
fn requests_in_flight_keep_their_generation() {
    let fake = fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("src"));
    let store = stack(&fake, "acme", &dir.path().join("cache"), &dir.path().join("keys"));
    let catalog = Catalog::open(&dir.path().join("catalog.sqlite")).unwrap();
    ingest_into(&r, &store, &catalog, &opts("shop", "HEAD~1")).unwrap();
    // A request pins its generation when it starts (INC-032)...
    let pinned = catalog.resolve("shop", "HEAD").unwrap().unwrap();
    let rec = catalog.generation(&pinned.generation).unwrap().unwrap();
    // ...a new generation is published meanwhile...
    ingest_into(&r, &store, &catalog, &opts("shop", "HEAD")).unwrap();
    assert_ne!(
        catalog.resolve("shop", "HEAD").unwrap().unwrap().generation,
        pinned.generation
    );
    // ...and the request still reads exactly what it started with: generations are immutable.
    let util = manifest::files(&store, &rec.root().unwrap())
        .unwrap()
        .into_iter()
        .find(|(p, _)| p == "app/util.py")
        .unwrap()
        .1;
    let old_blob = support_blob(&dir.path().join("src"), "HEAD~1:app/util.py");
    assert_eq!(util.blob_oid, old_blob);
}

fn support_blob(repo: &Path, spec: &str) -> String {
    let out = std::process::Command::new("git")
        .args(["rev-parse", spec])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

#[test]
fn garbage_collection_sweeps_object_storage() {
    let fake = fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("src"));
    let store = stack(&fake, "acme", &dir.path().join("cache"), &dir.path().join("keys"));
    let catalog = Catalog::open(&dir.path().join("catalog.sqlite")).unwrap();
    ingest_into(&r, &store, &catalog, &opts("shop", "HEAD~1")).unwrap();
    ingest_into(&r, &store, &catalog, &opts("shop", "HEAD")).unwrap();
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
    assert_eq!(report.forgotten.len(), 1);
    assert!(report.swept > 0 && report.swept < before, "{report:?}");
    assert_eq!(store.list().unwrap().len(), before - report.swept);
    // HEAD still reads in full.
    let head = catalog.resolve("shop", "HEAD").unwrap().unwrap();
    let g = catalog.generation(&head.generation).unwrap().unwrap();
    assert_eq!(manifest::files(&store, &g.root().unwrap()).unwrap().len(), 2);
}

#[test]
fn object_storage_over_tls() {
    let dir = tempfile::tempdir().unwrap();
    let Some(certs) = support::dev_certs(&dir.path().join("certs")) else {
        return;
    };
    let fake = support::fake_s3_tls(&certs);
    assert!(
        fake.config.endpoint.starts_with("https://"),
        "{}",
        fake.config.endpoint
    );
    let s = stack(&fake, "acme", &dir.path().join("cache"), dir.path());
    let k = SegmentKey::of_content("t", b"tls");
    s.put(&k, &"over TLS".to_string()).unwrap();
    assert_eq!(s.get::<String>(&k).unwrap(), Some("over TLS".to_string()));
    assert_eq!(fake.bad_signatures.load(Ordering::Relaxed), 0);
    // Without the development authority the server's certificate does not verify.
    let mut untrusted = fake.config.clone();
    untrusted.ca_file = None;
    let served = fake.requests.load(Ordering::Relaxed);
    assert!(S3::new(untrusted).unwrap().ensure_bucket().is_err());
    assert_eq!(
        fake.requests.load(Ordering::Relaxed),
        served,
        "no request reached the server"
    );
    // Plain HTTP to another host is refused unless a deployment opts in.
    let mut remote = fake.config.clone();
    remote.endpoint = "http://objects.example.com".into();
    let err = S3::new(remote.clone()).unwrap_err();
    assert!(err.to_string().contains("plain HTTP"), "{err}");
    remote.allow_plaintext = true;
    assert!(S3::new(remote).is_ok());
}

#[test]
fn keys_rotate_over_object_storage() {
    use cerag_server::crypt::{retire_keys, rewrap, rotate_data_key};
    let fake = fake_s3();
    let dir = tempfile::tempdir().unwrap();
    let r = repo(&dir.path().join("src"));
    let keys = dir.path().join("keys");
    let store = stack(&fake, "acme", &dir.path().join("cache"), &keys);
    let catalog = Catalog::open(&dir.path().join("catalog.sqlite")).unwrap();
    ingest_into(&r, &store, &catalog, &opts("shop", "HEAD")).unwrap();
    let head = |s: &Stack| {
        let state = catalog.resolve("shop", "HEAD").unwrap().unwrap();
        let g = catalog.generation(&state.generation).unwrap().unwrap();
        manifest::files(s, &g.root().unwrap()).unwrap().len()
    };
    assert_eq!(head(&store), 2);
    let n = store.list().unwrap().len();
    let kms = LocalKms::new(keys.join("kms"));
    let wrapped = FileKeys(keys.join("wrapped"));
    // KEK rotation, then a new data key.
    rewrap(&kms, "kek-1", "kek-2", "acme", &wrapped).unwrap();
    let key = rotate_data_key(&kms, "kek-2", "acme", &wrapped).unwrap();
    let store = EncryptedStore::new(store.into_inner(), key);
    assert_eq!(head(&store), 2, "old segments open under the ring");
    // Re-encrypt in object storage (through the cache), then retire the old key.
    assert_eq!(store.reencrypt().unwrap(), (n, 0));
    let usage = store.key_usage().unwrap();
    assert_eq!(usage.values().sum::<usize>(), n);
    assert_eq!(usage.len(), 1);
    assert_eq!(retire_keys(&kms, "kek-2", "acme", &wrapped, &usage).unwrap(), 1);
    // A fresh environment (empty cache) reads everything with the retired ring.
    let fresh = DataKey::load_or_create(&kms, "kek-2", "acme", &wrapped).unwrap();
    assert_eq!(fresh.ids().len(), 1);
    let s3 = S3::new(fake.config.clone()).unwrap();
    let cold = EncryptedStore::new(
        CachedStore::new(S3Store::new(s3, "acme"), dir.path().join("cache-2"), 64 << 20).unwrap(),
        fresh,
    );
    assert_eq!(head(&cold), 2);
    assert_eq!(fake.bad_signatures.load(Ordering::Relaxed), 0);
}
