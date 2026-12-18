//! Compliance evidence (SEC-074, BP-55): a run finds each kind of exception, passes once they are
//! fixed, and its bundle is tamper-evident and anchored in the audit log.

use cerag_authz::audit::{AuditLog, Event, MemoryAudit, Record};
use cerag_authz::{AuthzStore, Grant, MemoryStore, PathRule, PathRules, RepoAccess, Visibility};
use cerag_cas::SegmentKey;
use cerag_catalog::{Catalog, GenerationKind, GenerationRecord, LayerState, NewGeneration, Stats};
use cerag_server::compliance::{self, Options, Outcome};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Now: the audit log stamps records with the real clock.
fn now_ms() -> u64 {
    cerag_authz::audit::now_ms()
}

fn now_s() -> u64 {
    now_ms() / 1000
}
const MONO: &str = "github.com/acme/mono";
const LIB: &str = "github.com/acme/lib";

fn access(repo: &str, readers: &[&str], synced_at: u64) -> RepoAccess {
    RepoAccess {
        repo: repo.into(),
        host: "github.com".into(),
        owner: "acme".into(),
        visibility: Visibility::Private,
        readers: readers.iter().map(|r| r.to_string()).collect(),
        synced_at,
    }
}

fn rules() -> PathRules {
    PathRules {
        repo: MONO.into(),
        rules: vec![PathRule {
            path: "secret/".into(),
            readers: ["lead".to_string()].into(),
        }],
        source: "test".into(),
        synced_at: now_s(),
    }
}

fn publish(catalog: &Catalog, repo: &str, commit: &str, ref_name: &str, config: &str) {
    let rec = GenerationRecord::new(NewGeneration {
        repo: repo.into(),
        commit: commit.into(),
        parent: None,
        kind: GenerationKind::Base,
        root_manifest: SegmentKey::of_content("root", format!("{repo}{commit}{config}").as_bytes()),
        layers: BTreeMap::from([("lexical".to_string(), LayerState::Ready)]),
        extractor_set: "t".into(),
        config_hash: config.into(),
        model_versions: BTreeMap::new(),
        stats: Stats::default(),
        created_at_unix: now_s(),
    });
    let expect = catalog.resolve(repo, ref_name).unwrap().map(|s| s.version);
    catalog.publish(&rec, ref_name, expect).unwrap();
}

/// An audit log that serves altered records.
struct Altered(Vec<Record>);

impl AuditLog for Altered {
    fn append(&self, _: Event) -> Result<Record, String> {
        Err("read only".into())
    }
    fn read(&self, after: u64, limit: usize) -> Result<Vec<Record>, String> {
        Ok(self
            .0
            .iter()
            .filter(|r| r.seq > after)
            .take(limit)
            .cloned()
            .collect())
    }
}

fn outcome(e: &compliance::Evidence, id: &str) -> (Outcome, Vec<String>) {
    let c = e
        .checks
        .iter()
        .find(|c| c.id == id)
        .unwrap_or_else(|| panic!("no check {id}"));
    (c.outcome, c.findings.clone())
}

#[test]
fn a_compliance_run_finds_exceptions_and_its_bundle_is_tamper_evident() {
    let authz = MemoryStore::default();
    let catalog = Catalog::in_memory().unwrap();
    let log = MemoryAudit::new("acme");
    for i in 0..5 {
        log.append(Event {
            actor: format!("user:idp#u{i}"),
            action: if i == 4 { "access.denied" } else { "tool.call" }.into(),
            target: Some(MONO.into()),
            outcome: if i == 4 { "denied" } else { "ok" }.into(),
            ..Default::default()
        })
        .unwrap();
    }
    // Exceptions: stale permissions on one repository, a week-long break-glass grant, path rules with
    // no audience index, a failed control test.
    authz
        .put_access(&access(MONO, &["dev", "lead"], now_s() - 600))
        .unwrap();
    authz
        .put_access(&access(LIB, &["dev"], now_s() - 3 * 86_400))
        .unwrap();
    authz
        .put_grant(&Grant {
            id: "g-1".into(),
            operator: "ops".into(),
            repos: vec![MONO.into()],
            reason: "incident 7".into(),
            granted_by: "admin".into(),
            expires_at: now_s() + 7 * 86_400,
        })
        .unwrap();
    authz.put_path_rules(&rules()).unwrap();
    publish(&catalog, MONO, &"a".repeat(40), "HEAD", "c");
    let register = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/security/controls.yaml"
    ))
    .unwrap();
    let mut opts = Options::new(now_ms());
    opts.register = Some(register);
    opts.test_log = Some(
        "test paths::every_tool_answers_only_from_the_paths_each_caller_may_read ... ok\n\
         test trust::combining_takes_the_least_trusted_class ... FAILED\n"
            .into(),
    );
    let e = compliance::gather("acme", &authz, &catalog, &log, &opts).unwrap();
    assert_eq!(outcome(&e, "audit.chain").0, Outcome::Pass);
    let (o, f) = outcome(&e, "acl.fresh");
    assert_eq!(o, Outcome::Fail);
    assert!(f.len() == 1 && f[0].starts_with(LIB), "{f:?}");
    let (o, f) = outcome(&e, "breakglass.expiry");
    assert!(o == Outcome::Fail && f[0].contains("g-1"), "{f:?}");
    let (o, f) = outcome(&e, "paths.audiences");
    // One audience: dev, who may not read `secret/` (lead may read everything and is served from HEAD).
    assert!(o == Outcome::Fail && f.len() == 1, "{f:?}");
    let (o, f) = outcome(&e, "controls.tests");
    assert!(
        o == Outcome::Fail && f.len() == 1 && f[0].starts_with("C-01"),
        "{f:?}"
    );
    assert!(!e.passed());
    let c61 = e.controls.iter().find(|c| c.id == "C-61").unwrap();
    assert_eq!(c61.result, "passed");
    assert_eq!(
        e.controls.iter().find(|c| c.id == "C-02").unwrap().result,
        "not_run"
    );
    // The access review: every repository with its readers, rules and grants; the period's activity.
    let mono = e.access.repos.iter().find(|r| r.repo == MONO).unwrap();
    assert_eq!(mono.readers, vec!["dev", "lead"]);
    assert_eq!(
        mono.path_rules,
        vec![("secret/".to_string(), vec!["lead".to_string()])]
    );
    assert_eq!(mono.grants, vec!["g-1"]);
    assert_eq!(e.access.readers.get("dev"), Some(&2));
    assert_eq!(e.access.activity.get("tool.call ok"), Some(&4));
    assert_eq!(e.access.activity.get("access.denied denied"), Some(&1));

    // The bundle verifies, is anchored in the audit log, and any change to it is detected.
    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("first");
    let m = compliance::write_bundle(&first, &e, None).unwrap();
    assert!(!m.passed);
    assert_eq!(compliance::verify_bundle(&first).unwrap(), m);
    assert!(!compliance::anchored(&log, &m).unwrap());
    compliance::record_run(&log, "admin:compliance", &m).unwrap();
    assert!(compliance::anchored(&log, &m).unwrap());
    let summary = std::fs::read_to_string(first.join("summary.md")).unwrap();
    assert!(
        summary.contains("acl.fresh") && summary.contains("g-1 to ops"),
        "{summary}"
    );
    let csv = std::fs::read_to_string(first.join("access-review.csv")).unwrap();
    std::fs::write(first.join("access-review.csv"), csv.replace("lead", "mallory")).unwrap();
    assert!(
        compliance::verify_bundle(&first)
            .unwrap_err()
            .contains("access-review.csv")
    );
    std::fs::write(first.join("access-review.csv"), &csv).unwrap();
    let manifest = std::fs::read_to_string(first.join("manifest.json")).unwrap();
    std::fs::write(
        first.join("manifest.json"),
        manifest.replace("\"passed\": false", "\"passed\": true"),
    )
    .unwrap();
    assert!(
        compliance::verify_bundle(&first)
            .unwrap_err()
            .contains("manifest")
    );
    std::fs::write(first.join("manifest.json"), &manifest).unwrap();
    assert!(
        compliance::write_bundle(&first, &e, None)
            .unwrap_err()
            .contains("not empty")
    );

    // Fixed: permissions mirrored, the grant revoked, the audiences built at HEAD, the test passing.
    authz.put_access(&access(LIB, &["dev"], now_s() - 60)).unwrap();
    assert!(authz.revoke_grant("g-1").unwrap());
    let readers = ["dev", "lead"];
    for a in Arc::new(rules()).audiences(readers) {
        publish(
            &catalog,
            MONO,
            &"a".repeat(40),
            &a.ref_name(),
            &format!("audience:{}", a.key),
        );
    }
    opts.test_log = Some(opts.test_log.unwrap().replace("FAILED", "ok"));
    let e2 = compliance::gather("acme", &authz, &catalog, &log, &opts).unwrap();
    for c in &e2.checks {
        assert_ne!(c.outcome, Outcome::Fail, "{c:?}");
    }
    assert_eq!(outcome(&e2, "breakglass.expiry").0, Outcome::NotApplicable);
    assert!(e2.passed());
    // An audience left behind at an older commit fails again.
    publish(&catalog, MONO, &"b".repeat(40), "HEAD", "c");
    let (o, f) = outcome(
        &compliance::gather("acme", &authz, &catalog, &log, &opts).unwrap(),
        "paths.audiences",
    );
    assert!(o == Outcome::Fail && f[0].contains("but HEAD is at"), "{f:?}");
    // Bundles chain: the next names the previous digest.
    let second = dir.path().join("second");
    let m2 = compliance::write_bundle(&second, &e2, Some(m.digest.clone())).unwrap();
    assert_eq!(m2.prev.as_deref(), Some(m.digest.as_str()));
    assert!(m2.passed);

    // A log whose records were altered fails the chain check.
    let mut records = log.all();
    records[1].event.outcome = "denied".into();
    let e3 = compliance::gather("acme", &authz, &catalog, &Altered(records), &opts).unwrap();
    let (o, f) = outcome(&e3, "audit.chain");
    assert!(o == Outcome::Fail && f[0].contains('2'), "{f:?}");
}
