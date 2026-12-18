//! Compliance evidence (SEC-074, BP-55): periodic control tests and an access review, written as a
//! bundle an auditor can check.
//!
//! `cerag server compliance run` gathers, for one tenant:
//!
//! - **Control tests against the live deployment.** The audit log's hash chain verifies from genesis;
//!   every repository's mirrored permissions are fresh; every break-glass grant is short-lived; every
//!   repository with path rules has its audience indexes built at its indexed `HEAD`.
//! - **The control register.** Each control of `docs/security/controls.yaml` with the test that proves
//!   it and, given the log of a test run, whether that test passed.
//! - **An access review.** Who can read each repository, its path rules, the break-glass grants in
//!   force, and the period's denials and grants from the audit log.
//!
//! The bundle is a directory: `evidence.json` (everything), `access-review.csv`, `summary.md`, and
//! `manifest.json`, which holds the BLAKE3 hash of each file, the previous bundle's digest when given
//! (so bundles form a chain), and the bundle's own digest. The digest is also written to the audit log
//! (`compliance.run`), whose chain anchors it: altering a bundle afterwards no longer matches the log.
//!
//! The framework references are an indicative mapping to help an auditor find the evidence; they do not
//! claim certification.

use cerag_authz::audit::{self, AuditLog, Event, Record};
use cerag_authz::{AuthzStore, PathRules};
use cerag_catalog::CatalogStore;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

/// Evidence format version.
pub const FORMAT: &str = "cerag-compliance/1";

/// What a check found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The control held.
    Pass,
    /// The control did not hold; `findings` say where.
    Fail,
    /// Nothing to check (no repositories with path rules, say).
    NotApplicable,
}

/// One control test against the deployment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    /// Stable identifier.
    pub id: String,
    /// What it tests.
    pub title: String,
    /// Controls of the register it exercises.
    pub controls: Vec<String>,
    /// Result.
    pub outcome: Outcome,
    /// What was checked.
    pub detail: String,
    /// Each exception, one line each.
    pub findings: Vec<String>,
    /// Indicative framework references.
    pub frameworks: Vec<String>,
}

/// A control of the register and its test's latest result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlEvidence {
    /// `C-NN`.
    pub id: String,
    /// Title.
    pub title: String,
    /// `implemented` or `planned`.
    pub status: String,
    /// `<path>::<test>`.
    pub test: Option<String>,
    /// `passed`, `failed` or `not_run` (no test log, or the test was not in it).
    pub result: String,
}

/// One repository in the access review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoReview {
    /// Repository.
    pub repo: String,
    /// `public`, `internal` or `private`.
    pub visibility: String,
    /// Logins that can read it (as mirrored from the host).
    pub readers: Vec<String>,
    /// When its permissions were last mirrored (Unix seconds).
    pub synced_at: u64,
    /// Path rules: each rule's path and its readers.
    pub path_rules: Vec<(String, Vec<String>)>,
    /// Break-glass grants in force that cover it.
    pub grants: Vec<String>,
}

/// The access review.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessReview {
    /// Per repository.
    pub repos: Vec<RepoReview>,
    /// Logins with read access, and how many repositories each reads.
    pub readers: BTreeMap<String, usize>,
    /// Break-glass grants in force: id, operator, repositories, reason, granted by, expiry.
    pub grants: Vec<cerag_authz::acl::Grant>,
    /// Audit counts in the period, by action and outcome (`acl.sync ok`, `access.denied denied`).
    pub activity: BTreeMap<String, u64>,
}

/// The evidence of one run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    /// [`FORMAT`].
    pub format: String,
    /// Tenant.
    pub tenant: String,
    /// When it was gathered (Unix milliseconds).
    pub generated_at_ms: u64,
    /// The period the activity covers (Unix milliseconds).
    pub period_ms: (u64, u64),
    /// Control tests against the deployment.
    pub checks: Vec<Check>,
    /// The control register and test results.
    pub controls: Vec<ControlEvidence>,
    /// The access review.
    pub access: AccessReview,
    /// The audit log's head when gathered: record count and hash.
    pub audit_head: (u64, String),
}

impl Evidence {
    /// Whether every check passed (or had nothing to check).
    pub fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.outcome != Outcome::Fail)
    }
}

/// What a run needs beyond the stores.
#[derive(Debug, Clone)]
pub struct Options {
    /// Now (Unix milliseconds).
    pub now_ms: u64,
    /// How far back the activity goes.
    pub period_ms: u64,
    /// Oldest acceptable permission mirror (seconds); SEC-020 mirrors at least daily.
    pub max_acl_age_s: u64,
    /// Longest acceptable break-glass grant left (seconds).
    pub max_grant_s: u64,
    /// The control register (`docs/security/controls.yaml`), if given.
    pub register: Option<String>,
    /// Output of a test run (`cargo test` lines `test NAME ... ok`), if given.
    pub test_log: Option<String>,
}

impl Options {
    /// Defaults: a 30-day period, permissions at most 24 hours old, grants of at most 24 hours.
    pub fn new(now_ms: u64) -> Self {
        Self {
            now_ms,
            period_ms: 30 * 86_400_000,
            max_acl_age_s: 86_400,
            max_grant_s: 86_400,
            register: None,
            test_log: None,
        }
    }
}

fn frameworks(refs: &[&str]) -> Vec<String> {
    refs.iter().map(|s| s.to_string()).collect()
}

fn check(
    id: &str,
    title: &str,
    controls: &[&str],
    detail: String,
    findings: Vec<String>,
    applicable: bool,
    refs: &[&str],
) -> Check {
    Check {
        id: id.into(),
        title: title.into(),
        controls: controls.iter().map(|s| s.to_string()).collect(),
        outcome: if !applicable {
            Outcome::NotApplicable
        } else if findings.is_empty() {
            Outcome::Pass
        } else {
            Outcome::Fail
        },
        detail,
        findings,
        frameworks: frameworks(refs),
    }
}

/// Every record of the audit log.
fn all_records(log: &dyn AuditLog) -> Result<Vec<Record>, String> {
    let mut all = Vec::new();
    let mut cursor = 0;
    loop {
        let page = log.read(cursor, 10_000)?;
        let Some(last) = page.last() else { break };
        cursor = last.seq;
        all.extend(page);
    }
    Ok(all)
}

#[derive(Deserialize)]
struct Register {
    controls: Vec<RegisterControl>,
}

#[derive(Deserialize)]
struct RegisterControl {
    id: String,
    title: String,
    status: String,
    #[serde(default)]
    test: Option<String>,
}

/// Test results from `cargo test` output: the last segment of each test's path, passed or not.
fn test_results(log: &str) -> BTreeMap<String, bool> {
    let mut out = BTreeMap::new();
    for line in log.lines() {
        let Some(rest) = line.trim().strip_prefix("test ") else {
            continue;
        };
        let Some((name, result)) = rest.split_once(" ... ") else {
            continue;
        };
        let leaf = name.rsplit("::").next().unwrap_or(name).trim().to_string();
        let result = result.trim();
        if result == "ignored" {
            continue;
        }
        let ok = result == "ok";
        // A test that fails anywhere counts as failed.
        let e = out.entry(leaf).or_insert(ok);
        *e = *e && ok;
    }
    out
}

/// Gathers the evidence. `log` is the tenant's audit log; nothing is written.
pub fn gather(
    tenant: &str,
    authz: &dyn AuthzStore,
    catalog: &dyn CatalogStore,
    log: &dyn AuditLog,
    opts: &Options,
) -> Result<Evidence, String> {
    let now_s = opts.now_ms / 1000;
    let since = opts.now_ms.saturating_sub(opts.period_ms);
    let mut checks = Vec::new();

    // 1. The audit log is intact from genesis (SEC-070).
    let records = all_records(log)?;
    let (detail, findings) = match audit::verify(&records, audit::GENESIS) {
        Ok(()) => (
            format!("{} records verified from genesis", records.len()),
            Vec::new(),
        ),
        Err(e) => (format!("{} records read", records.len()), vec![e.to_string()]),
    };
    checks.push(check(
        "audit.chain",
        "The audit log is append-only and its hash chain verifies",
        &["C-37"],
        detail,
        findings,
        true,
        &["SOC 2 CC7.2", "SOC 2 CC4.1", "ISO/IEC 27001:2022 A.8.15"],
    ));

    // 2. Mirrored permissions are fresh (SEC-020, SEC-021).
    let repos = authz.mirrored().map_err(|e| e.0)?;
    let mut access = Vec::new();
    let mut stale = Vec::new();
    for r in &repos {
        if let Some(a) = authz.access(r).map_err(|e| e.0)? {
            if now_s.saturating_sub(a.synced_at) > opts.max_acl_age_s {
                stale.push(format!(
                    "{r}: permissions last mirrored {} h ago",
                    now_s.saturating_sub(a.synced_at) / 3600
                ));
            }
            access.push(a);
        }
    }
    checks.push(check(
        "acl.fresh",
        "Every repository's permissions were mirrored from its host recently",
        &["C-31"],
        format!(
            "{} repositories; limit {} h",
            access.len(),
            opts.max_acl_age_s / 3600
        ),
        stale,
        !access.is_empty(),
        &["SOC 2 CC6.2", "SOC 2 CC6.3", "ISO/IEC 27001:2022 A.5.18"],
    ));

    // 3. Break-glass grants are short-lived (SEC-027).
    let grants = authz.grants(now_s).map_err(|e| e.0)?;
    let long: Vec<String> = grants
        .iter()
        .filter(|g| g.expires_at.saturating_sub(now_s) > opts.max_grant_s)
        .map(|g| {
            format!(
                "grant {} to {} has {} h left",
                g.id,
                g.operator,
                g.expires_at.saturating_sub(now_s) / 3600
            )
        })
        .collect();
    checks.push(check(
        "breakglass.expiry",
        "Break-glass grants in force expire within the limit",
        &["C-38"],
        format!(
            "{} grants in force; limit {} h",
            grants.len(),
            opts.max_grant_s / 3600
        ),
        long,
        !grants.is_empty(),
        &["SOC 2 CC6.1", "ISO/IEC 27001:2022 A.8.2"],
    ));

    // 4. Path rules are enforced: every audience index exists at the indexed HEAD (SEC-025).
    let rules = authz.path_rules().map_err(|e| e.0)?;
    let mut missing = Vec::new();
    for pr in &rules {
        let head = catalog
            .resolve(&pr.repo, "HEAD")
            .map_err(|e| e.to_string())?
            .and_then(|s| catalog.generation(&s.generation).ok().flatten());
        let Some(head) = head else {
            // Not indexed yet: nothing is served, so nothing can leak.
            continue;
        };
        let readers: BTreeSet<String> = access
            .iter()
            .find(|a| a.repo == pr.repo)
            .map(|a| a.readers.clone())
            .unwrap_or_default();
        for a in Arc::new(pr.clone()).audiences(readers.iter().map(String::as_str)) {
            let built = catalog
                .resolve(&pr.repo, &a.ref_name())
                .map_err(|e| e.to_string())?
                .and_then(|s| catalog.generation(&s.generation).ok().flatten());
            match built {
                Some(g) if g.commit == head.commit => {}
                Some(g) => missing.push(format!(
                    "{}: audience {} is at {} but HEAD is at {} (gated callers are refused until it is rebuilt)",
                    pr.repo,
                    a.key,
                    &g.commit[..g.commit.len().min(12)],
                    &head.commit[..head.commit.len().min(12)]
                )),
                None => missing.push(format!(
                    "{}: audience {} has no index (gated callers are refused until it is built)",
                    pr.repo, a.key
                )),
            }
        }
    }
    checks.push(check(
        "paths.audiences",
        "Repositories with path rules serve every caller from an index of only the paths they may read",
        &["C-61"],
        format!("{} repositories with path rules", rules.len()),
        missing,
        !rules.is_empty(),
        &["SOC 2 CC6.1", "ISO/IEC 27001:2022 A.8.3"],
    ));

    // The register and its tests.
    let results = opts.test_log.as_deref().map(test_results);
    let mut controls = Vec::new();
    if let Some(text) = &opts.register {
        let reg: Register = serde_norway::from_str(text).map_err(|e| format!("control register: {e}"))?;
        let mut failed = Vec::new();
        for c in reg.controls {
            let result = match (&results, &c.test) {
                (Some(r), Some(t)) => {
                    let leaf = t.rsplit("::").next().unwrap_or(t);
                    match r.get(leaf) {
                        Some(true) => "passed",
                        Some(false) => {
                            failed.push(format!("{}: {t} failed", c.id));
                            "failed"
                        }
                        None => "not_run",
                    }
                }
                _ => "not_run",
            };
            controls.push(ControlEvidence {
                id: c.id,
                title: c.title,
                status: c.status,
                test: c.test,
                result: result.into(),
            });
        }
        if let Some(r) = &results {
            let ran = controls.iter().filter(|c| c.result != "not_run").count();
            checks.push(check(
                "controls.tests",
                "The tests that prove each control passed in the supplied test run",
                &["C-62"],
                format!(
                    "{ran} of {} control tests found in a run of {} tests",
                    controls.len(),
                    r.len()
                ),
                failed,
                ran > 0,
                &["SOC 2 CC4.1", "ISO/IEC 27001:2022 A.5.35"],
            ));
        }
    }

    // The access review.
    let mut readers: BTreeMap<String, usize> = BTreeMap::new();
    let mut review = Vec::new();
    for a in &access {
        for l in &a.readers {
            *readers.entry(l.clone()).or_default() += 1;
        }
        let pr: Option<&PathRules> = rules.iter().find(|r| r.repo == a.repo);
        review.push(RepoReview {
            repo: a.repo.clone(),
            visibility: format!("{:?}", a.visibility).to_lowercase(),
            readers: a.readers.iter().cloned().collect(),
            synced_at: a.synced_at,
            path_rules: pr
                .map(|p| {
                    p.rules
                        .iter()
                        .map(|r| (r.path.clone(), r.readers.iter().cloned().collect()))
                        .collect()
                })
                .unwrap_or_default(),
            grants: grants
                .iter()
                .filter(|g| g.repos.iter().any(|r| r == &a.repo || r == "*"))
                .map(|g| g.id.clone())
                .collect(),
        });
    }
    let mut activity: BTreeMap<String, u64> = BTreeMap::new();
    for r in records.iter().filter(|r| r.at_ms >= since) {
        *activity
            .entry(format!("{} {}", r.event.action, r.event.outcome))
            .or_default() += 1;
    }
    Ok(Evidence {
        format: FORMAT.into(),
        tenant: tenant.into(),
        generated_at_ms: opts.now_ms,
        period_ms: (since, opts.now_ms),
        checks,
        controls,
        access: AccessReview {
            repos: review,
            readers,
            grants,
            activity,
        },
        audit_head: (
            records.len() as u64,
            records
                .last()
                .map_or(audit::GENESIS.to_string(), |r| r.hash.clone()),
        ),
    })
}

/// The bundle's manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// [`FORMAT`].
    pub format: String,
    /// Tenant.
    pub tenant: String,
    /// When the evidence was gathered (Unix milliseconds).
    pub generated_at_ms: u64,
    /// BLAKE3 of each file.
    pub files: BTreeMap<String, String>,
    /// The previous bundle's digest, if this one continues a chain.
    pub prev: Option<String>,
    /// BLAKE3 over the format, tenant, time, files and previous digest.
    pub digest: String,
    /// Whether every check passed.
    pub passed: bool,
}

fn manifest_digest(m: &Manifest) -> String {
    let mut h = blake3::Hasher::new_derive_key("cerag compliance bundle v1");
    h.update(m.format.as_bytes());
    h.update(&[0]);
    h.update(m.tenant.as_bytes());
    h.update(&m.generated_at_ms.to_le_bytes());
    for (k, v) in &m.files {
        h.update(&[0]);
        h.update(k.as_bytes());
        h.update(&[0]);
        h.update(v.as_bytes());
    }
    h.update(&[1]);
    h.update(m.prev.as_deref().unwrap_or("").as_bytes());
    h.update(&[m.passed as u8]);
    h.finalize().to_hex().to_string()
}

fn csv(s: &str) -> String {
    if s.contains([',', '"', '\n']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

fn summary(e: &Evidence) -> String {
    let mut s = format!(
        "# Compliance evidence: {}\n\nGathered at {} (Unix ms) over the {} days before. Audit log head: record {}, hash `{}`.\n\n## Control tests\n\n| Check | Outcome | Detail | Frameworks (indicative) |\n|---|---|---|---|\n",
        e.tenant,
        e.generated_at_ms,
        (e.period_ms.1 - e.period_ms.0) / 86_400_000,
        e.audit_head.0,
        e.audit_head.1
    );
    for c in &e.checks {
        s.push_str(&format!(
            "| {} | {:?} | {} | {} |\n",
            c.id,
            c.outcome,
            c.detail,
            c.frameworks.join(", ")
        ));
    }
    let failing: Vec<&Check> = e.checks.iter().filter(|c| c.outcome == Outcome::Fail).collect();
    if !failing.is_empty() {
        s.push_str("\n## Exceptions\n\n");
        for c in failing {
            for f in &c.findings {
                s.push_str(&format!("- {}: {f}\n", c.id));
            }
        }
    }
    if !e.controls.is_empty() {
        let n = |r: &str| e.controls.iter().filter(|c| c.result == r).count();
        s.push_str(&format!(
            "\n## Control register\n\n{} controls: {} tests passed, {} failed, {} not run.\n",
            e.controls.len(),
            n("passed"),
            n("failed"),
            n("not_run")
        ));
    }
    s.push_str(&format!(
        "\n## Access review\n\n{} repositories, {} distinct readers, {} break-glass grants in force. Per-repository detail is in `access-review.csv`.\n\n| Activity in the period | Count |\n|---|---|\n",
        e.access.repos.len(),
        e.access.readers.len(),
        e.access.grants.len()
    ));
    for (k, v) in &e.access.activity {
        s.push_str(&format!("| {k} | {v} |\n"));
    }
    s
}

/// Writes the bundle into `dir` (created; must be empty or absent) and returns its manifest. `prev` is
/// the previous bundle's manifest digest.
pub fn write_bundle(dir: &Path, e: &Evidence, prev: Option<String>) -> Result<Manifest, String> {
    if dir.exists()
        && std::fs::read_dir(dir)
            .map_err(|x| format!("{}: {x}", dir.display()))?
            .next()
            .is_some()
    {
        return Err(format!("{} is not empty", dir.display()));
    }
    std::fs::create_dir_all(dir).map_err(|x| format!("{}: {x}", dir.display()))?;
    let mut rows = String::from("repo,visibility,synced_at,reader_count,readers,path_rules,grants\n");
    for r in &e.access.repos {
        let rules: Vec<String> = r
            .path_rules
            .iter()
            .map(|(p, l)| format!("{p}={}", l.join("|")))
            .collect();
        rows.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            csv(&r.repo),
            r.visibility,
            r.synced_at,
            r.readers.len(),
            csv(&r.readers.join(" ")),
            csv(&rules.join("; ")),
            csv(&r.grants.join(" "))
        ));
    }
    let files: Vec<(&str, String)> = vec![
        (
            "evidence.json",
            serde_json::to_string_pretty(e).map_err(|x| x.to_string())?,
        ),
        ("access-review.csv", rows),
        ("summary.md", summary(e)),
    ];
    let mut hashes = BTreeMap::new();
    for (name, text) in &files {
        std::fs::write(dir.join(name), text).map_err(|x| format!("{name}: {x}"))?;
        hashes.insert(
            name.to_string(),
            blake3::hash(text.as_bytes()).to_hex().to_string(),
        );
    }
    let mut m = Manifest {
        format: FORMAT.into(),
        tenant: e.tenant.clone(),
        generated_at_ms: e.generated_at_ms,
        files: hashes,
        prev,
        digest: String::new(),
        passed: e.passed(),
    };
    m.digest = manifest_digest(&m);
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string_pretty(&m).map_err(|x| x.to_string())?,
    )
    .map_err(|x| format!("manifest.json: {x}"))?;
    Ok(m)
}

/// Checks a bundle: each file matches its hash and the manifest its digest. Returns the manifest.
pub fn verify_bundle(dir: &Path) -> Result<Manifest, String> {
    let text =
        std::fs::read_to_string(dir.join("manifest.json")).map_err(|x| format!("manifest.json: {x}"))?;
    let m: Manifest = serde_json::from_str(&text).map_err(|x| format!("manifest.json: {x}"))?;
    for (name, want) in &m.files {
        let got = blake3::hash(&std::fs::read(dir.join(name)).map_err(|x| format!("{name}: {x}"))?)
            .to_hex()
            .to_string();
        if &got != want {
            return Err(format!("{name} has changed since the bundle was written"));
        }
    }
    if manifest_digest(&m) != m.digest {
        return Err("the manifest has changed since the bundle was written".into());
    }
    Ok(m)
}

/// Records a run in the audit log, which anchors the bundle's digest in the log's hash chain.
pub fn record_run(log: &dyn AuditLog, actor: &str, m: &Manifest) -> Result<Record, String> {
    log.append(Event {
        actor: actor.into(),
        action: "compliance.run".into(),
        outcome: if m.passed { "ok" } else { "error" }.into(),
        detail: serde_json::json!({ "digest": m.digest, "prev": m.prev }),
        ..Default::default()
    })
}

/// Whether the audit log holds a `compliance.run` record for this bundle's digest.
pub fn anchored(log: &dyn AuditLog, m: &Manifest) -> Result<bool, String> {
    Ok(all_records(log)?.iter().any(|r| {
        r.event.action == "compliance.run" && r.event.detail["digest"].as_str() == Some(m.digest.as_str())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_test_output_gives_each_tests_result() {
        let r = test_results(
            "running 3 tests\ntest a::b::one ... ok\ntest two ... FAILED\ntest x::three ... ignored\ntest c::one ... ok\n",
        );
        assert_eq!(r.get("one"), Some(&true));
        assert_eq!(r.get("two"), Some(&false));
        assert_eq!(r.get("three"), None, "an ignored test did not run");
    }
}
