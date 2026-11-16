//! The catalogue conformance suite on the SQLite backend (BP-22). `cerag-server` runs the same suite on
//! Postgres.

use cerag_catalog::Catalog;
use cerag_catalog::store::conformance;

fn fresh() -> Catalog {
    Catalog::in_memory().unwrap()
}

#[test]
fn sqlite_publish_and_resolve() {
    conformance::publish_and_resolve(&fresh());
}

#[test]
fn sqlite_rollback() {
    conformance::rollback(&fresh());
}

#[test]
fn sqlite_retention() {
    conformance::retention(&fresh());
}

#[test]
fn sqlite_concurrent_publish() {
    let dir = tempfile::tempdir().unwrap();
    let c = Catalog::open(&dir.path().join("catalog.db")).unwrap();
    conformance::concurrent_publish(&c, 8, 25);
}

#[test]
fn sqlite_backup_and_restore() {
    conformance::backup_and_restore(&fresh(), &fresh());
}

#[test]
fn sqlite_package_catalogue() {
    conformance::package_catalogue(&fresh());
}

#[test]
fn sqlite_observations_and_settings() {
    conformance::observations_and_settings(&fresh());
}

#[test]
fn sqlite_purge_repository() {
    conformance::purge_repository(&fresh());
}

#[test]
fn sqlite_refs_observations_and_artefacts() {
    conformance::refs_observations_and_artefacts(&fresh());
}
