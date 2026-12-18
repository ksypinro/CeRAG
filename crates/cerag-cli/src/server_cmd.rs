//! `cerag server …`: jobs against a tenant's server storage (BP-22), configured by a TOML file
//! ([`cerag_server::config::ServerConfig`]). The Helm chart runs `cerag server gc` as a CronJob.

use crate::index_cmd::fail;
use cerag_server::config::ServerConfig;
use cerag_server::crypt;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag server run --config FILE
       cerag server migrate --config FILE
       cerag server gc --config FILE
       cerag server keys status|rotate|reencrypt --config FILE
       cerag server keys rewrap --config FILE --to NEW_KMS_KEY_REF
       cerag server audit verify|export --config FILE [--after SEQ] [--out FILE]
       cerag server delete repo NAME --config FILE --yes
       cerag server delete tenant --config FILE --audit-export FILE --yes
       cerag server break-glass grant --config FILE --operator ISSUER#SUBJECT --reason TEXT
                                      --approved-by NAME [--ttl SECS] [--repo NAME]...
       cerag server break-glass list|revoke ID --config FILE
       cerag server paths set NAME --config FILE --rules FILE
       cerag server paths show [NAME] --config FILE
       cerag server paths remove NAME --config FILE --yes
       cerag server compliance run --config FILE --out DIR [--controls FILE] [--test-log FILE]
                                   [--prev DIR] [--days N] [--max-acl-age-hours N]
                                   [--max-grant-hours N]
       cerag server compliance verify DIR --config FILE";

fn options<'a>(args: &[&'a str]) -> Result<(ServerConfig, Option<&'a str>), String> {
    let (mut config, mut to) = (None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match *a {
            "--config" => config = it.next().copied(),
            "--to" => to = it.next().copied(),
            other => return Err(format!("unexpected argument `{other}`\n{USAGE}")),
        }
    }
    let path = config.ok_or_else(|| format!("--config FILE is required\n{USAGE}"))?;
    Ok((ServerConfig::load(Path::new(path))?, to))
}

/// The tenant's catalogue, after checking the configuration names the KEK the catalogue records.
fn catalog(cfg: &ServerConfig) -> Result<cerag_server::pg::PgCatalog, String> {
    let catalog = cfg.catalog()?;
    let recorded = catalog.kms_key_ref().map_err(|e| e.to_string())?;
    if recorded != cfg.tenant.kms_key_ref {
        return Err(format!(
            "the catalogue records KEK `{recorded}` for tenant {}, but the configuration names `{}` (after `keys rewrap`, update tenant.kms_key_ref)",
            cfg.tenant.name, cfg.tenant.kms_key_ref
        ));
    }
    Ok(catalog)
}

/// `cerag server run --config FILE`: the event pipeline (BP-23): the webhook gateway, the router,
/// the workers per priority, and reconciliation on a schedule. Runs until stopped.
pub fn run(args: &[&str]) -> ExitCode {
    use cerag_server::bus::Bus;
    use cerag_server::pipeline::{LogNotifier, Pipeline, PipelineOptions};
    use std::sync::Arc;
    let go = || -> Result<(), String> {
        let (cfg, _) = options(args)?;
        let p = cfg
            .pipeline
            .clone()
            .ok_or("the configuration has no [pipeline] section")?;
        if cfg.connectors.is_empty() {
            return Err("the configuration has no [[connector]]".into());
        }
        let catalog = Arc::new(catalog(&cfg)?);
        let store = cfg.store(catalog.tenant_id())?;
        let connectors = cfg
            .connectors
            .iter()
            .map(|c| c.build())
            .collect::<Result<Vec<_>, _>>()?;
        let bus: Arc<dyn Bus> = if p.nats == "memory" {
            Arc::new(cerag_server::bus::MemoryBus::new())
        } else {
            Arc::new(cerag_server::jetstream::JetStream::connect(&p.nats).map_err(|e| e.to_string())?)
        };
        let mut opts = PipelineOptions::new(&p.mirrors);
        opts.all_branches = p.all_branches;
        opts.max_overlays = p.max_overlays;
        opts.coalesce = std::time::Duration::from_millis(p.coalesce_ms);
        opts.isolation = crate::index_cmd::parse_isolation();
        opts.max_repos = p.max_repos;
        opts.freshness = p.freshness;
        let pipeline = Arc::new({
            let mut pl = Pipeline::new(
                bus.clone(),
                connectors.clone(),
                catalog.clone(),
                Arc::new(store),
                Arc::new(LogNotifier),
                opts,
            )
            .map_err(|e| e.to_string())?
            // Permissions are mirrored and changes audited in the tenant's catalogue (BP-24).
            .with_permissions(catalog.clone())
            .with_audit(catalog.clone());
            if let Some(p) = cfg.pseudonymiser()? {
                pl = pl.with_pseudonyms(Arc::new(p));
            }
            pl
        });
        let repos = p
            .repos
            .iter()
            .map(|r| cerag_connectors::RepoName::parse(r).ok_or_else(|| format!("bad repository name `{r}`")))
            .collect::<Result<Vec<_>, _>>()?;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _workers = pipeline.run(stop.clone());
        let _reconciler = pipeline.reconcile_every(
            repos.clone(),
            std::time::Duration::from_secs(p.reconcile_secs.max(10)),
            stop.clone(),
        );
        // Freshness alarms and the audit sampler (BP-25).
        let _watch = pipeline.watch_every(
            repos,
            std::time::Duration::from_secs(p.watch_secs.max(5)),
            p.audit_files,
            stop,
        );
        let gateway = cerag_server::gateway::Gateway::new(connectors, bus);
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind(&p.listen)
                .await
                .map_err(|e| format!("{}: {e}", p.listen))?;
            eprintln!(
                "cerag: pipeline running; webhooks at http://{}/webhooks/<host>",
                listener.local_addr().map_err(|e| e.to_string())?
            );
            gateway
                .serve(listener, std::future::pending())
                .await
                .map_err(|e| e.to_string())
        })
    };
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag server migrate --config FILE`: the catalogue's schema migrations (the Helm pre-install and
/// pre-upgrade hook). Safe to run from several processes at once.
pub fn migrate(args: &[&str]) -> ExitCode {
    let run = || -> Result<i32, String> {
        let (cfg, _) = options(args)?;
        // Connecting creates the tenant's schema and migrates it.
        cfg.catalog()?;
        Ok(cerag_server::pg::MIGRATIONS.last().map_or(0, |m| m.0))
    };
    match run() {
        Ok(v) => {
            println!("catalogue schema at version {v}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag server gc --config FILE`: the retention schedules (SEC-063), then one garbage collection over
/// the Postgres catalogue and object storage with the file's generation policy.
pub fn gc(args: &[&str]) -> ExitCode {
    let run = || -> Result<cerag_catalog::GcReport, String> {
        let (cfg, _) = options(args)?;
        let catalog = catalog(&cfg)?;
        let now = cerag_catalog::catalog::now();
        let expired = cerag_server::governance::apply_retention(&catalog, &cfg.retention, now)?;
        let total: u64 = expired.values().sum();
        println!("retention removed {total} rows {expired:?}");
        let store = cfg.store(catalog.tenant_id())?;
        cerag_catalog::gc::collect(&catalog, &store, cfg.gc_policy()).map_err(|e| e.to_string())
    };
    match run() {
        Ok(r) => {
            println!(
                "kept {} generations, forgot {}, marked {} objects, swept {}, {} too young to sweep",
                r.retained,
                r.forgotten.len(),
                r.marked,
                r.swept,
                r.young
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn hex(id: &crypt::KeyId) -> String {
    id.iter().map(|b| format!("{b:02x}")).collect()
}

/// `cerag server keys …`: data-key and KEK rotation (SEC-061).
pub fn keys(op: &str, args: &[&str]) -> ExitCode {
    let run = || -> Result<(), String> {
        let (cfg, to) = options(args)?;
        let catalog = catalog(&cfg)?;
        let tenant = catalog.tenant_id().to_string();
        let kms = cfg.kms();
        let wrapped = cfg.wrapped()?;
        let wrapped = wrapped.as_ref();
        let key_ref = cfg.tenant.kms_key_ref.as_str();
        match op {
            "status" => {
                let store = cfg.store(&tenant)?;
                let usage = store.key_usage().map_err(|e| e.to_string())?;
                for (i, id) in store.key().ids().iter().enumerate() {
                    println!(
                        "{} {}  {} objects",
                        if i == 0 { "current" } else { "older  " },
                        hex(id),
                        usage.get(id).copied().unwrap_or(0)
                    );
                }
                println!("KEK {key_ref}");
            }
            "rotate" => {
                let k = crypt::rotate_data_key(&kms, key_ref, &tenant, wrapped).map_err(|e| e.to_string())?;
                println!(
                    "new current data key {}; run `cerag server keys reencrypt` to move older segments to it",
                    hex(&k.id())
                );
            }
            "reencrypt" => {
                let store = cfg.store(&tenant)?;
                let (moved, already) = store.reencrypt().map_err(|e| e.to_string())?;
                let usage = store.key_usage().map_err(|e| e.to_string())?;
                let retired =
                    crypt::retire_keys(&kms, key_ref, &tenant, wrapped, &usage).map_err(|e| e.to_string())?;
                println!(
                    "re-encrypted {moved} objects ({already} already current); retired {retired} older keys"
                );
            }
            "rewrap" => {
                let new_ref = to.ok_or_else(|| format!("--to NEW_KMS_KEY_REF is required\n{USAGE}"))?;
                let n = crypt::rewrap(&kms, key_ref, new_ref, &tenant, wrapped).map_err(|e| e.to_string())?;
                catalog.set_kms_key_ref(new_ref).map_err(|e| e.to_string())?;
                println!(
                    "re-wrapped {n} data keys under {new_ref}; set tenant.kms_key_ref = \"{new_ref}\" in the configuration"
                );
            }
            _ => return Err(USAGE.to_string()),
        }
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// Flags for the governance commands: `--config`, and the rest by name.
struct Flags {
    cfg: ServerConfig,
    values: std::collections::BTreeMap<String, Vec<String>>,
    yes: bool,
    positional: Vec<String>,
}

impl Flags {
    fn parse(args: &[&str], with_value: &[&str]) -> Result<Self, String> {
        let (mut config, mut values, mut yes, mut positional) = (
            None,
            std::collections::BTreeMap::<String, Vec<String>>::new(),
            false,
            Vec::new(),
        );
        let mut it = args.iter();
        while let Some(a) = it.next() {
            match *a {
                "--config" => config = it.next().copied(),
                "--yes" => yes = true,
                f if with_value.contains(&f) => {
                    let v = it.next().ok_or_else(|| format!("{f} needs a value"))?;
                    values
                        .entry(f.trim_start_matches('-').to_string())
                        .or_default()
                        .push(v.to_string());
                }
                f if f.starts_with("--") => return Err(format!("unexpected argument `{f}`\n{USAGE}")),
                p => positional.push(p.to_string()),
            }
        }
        let path = config.ok_or_else(|| format!("--config FILE is required\n{USAGE}"))?;
        Ok(Self {
            cfg: ServerConfig::load(Path::new(path))?,
            values,
            yes,
            positional,
        })
    }

    fn one(&self, name: &str) -> Option<&str> {
        self.values.get(name).and_then(|v| v.last()).map(String::as_str)
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.values.get(name).cloned().unwrap_or_default()
    }
}

fn admin() -> String {
    format!(
        "admin:{}",
        std::env::var("USER").unwrap_or_else(|_| "unknown".into())
    )
}

/// `cerag server audit verify|export`: checks the hash chain of the tenant's audit log, or writes it
/// as JSON Lines for a security monitoring system (SEC-071).
pub fn audit(op: &str, args: &[&str]) -> ExitCode {
    use cerag_authz::audit::{self, AuditLog};
    let run = || -> Result<String, String> {
        let f = Flags::parse(args, &["--after", "--out"])?;
        let catalog = catalog(&f.cfg)?;
        let after: u64 = f
            .one("after")
            .map(str::parse)
            .transpose()
            .map_err(|e| format!("--after: {e}"))?
            .unwrap_or(0);
        let mut all = Vec::new();
        let mut cursor = after;
        loop {
            let page = catalog.read(cursor, 10_000)?;
            let Some(last) = page.last() else { break };
            cursor = last.seq;
            all.extend(page);
        }
        match op {
            "verify" => {
                let before = if after == 0 {
                    audit::GENESIS.to_string()
                } else {
                    catalog
                        .read(after - 1, 1)?
                        .first()
                        .map(|r| r.hash.clone())
                        .ok_or("no record before --after")?
                };
                audit::verify(&all, &before).map_err(|e| e.to_string())?;
                Ok(format!(
                    "audit chain verified: {} records, head {}",
                    all.len(),
                    all.last().map_or(before.as_str(), |r| r.hash.as_str())
                ))
            }
            "export" => {
                let mut text = String::new();
                for r in &all {
                    text.push_str(&serde_json::to_string(r).map_err(|e| e.to_string())?);
                    text.push('\n');
                }
                match f.one("out") {
                    Some(p) => {
                        std::fs::write(p, &text).map_err(|e| format!("{p}: {e}"))?;
                        Ok(format!("exported {} records to {p}", all.len()))
                    }
                    None => {
                        print!("{text}");
                        Ok(String::new())
                    }
                }
            }
            _ => Err(USAGE.into()),
        }
    };
    match run() {
        Ok(m) => {
            if !m.is_empty() {
                eprintln!("{m}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag server delete repo NAME | tenant`: deletes everything derived from a repository or a whole
/// tenant and prints the deletion report (SEC-064). Both need `--yes`; a tenant also needs its audit
/// log exported first (`--audit-export FILE`), because the log goes with the tenant's schema.
/// A pipeline over the tenant's catalogue, store and mirrors, for administrative work that must act
/// as the pipeline does (deletion, path rules).
fn admin_pipeline(
    cfg: &ServerConfig,
) -> Result<cerag_server::pipeline::Pipeline<cerag_server::config::TenantStore>, String> {
    use std::sync::Arc;
    let catalog = Arc::new(catalog(cfg)?);
    let store = cfg.store(catalog.tenant_id())?;
    let mirrors = cfg
        .pipeline
        .as_ref()
        .map(|p| p.mirrors.clone())
        .unwrap_or_else(|| std::env::temp_dir().join("cerag-no-mirrors"));
    Ok(cerag_server::pipeline::Pipeline::new(
        Arc::new(cerag_server::bus::MemoryBus::new()),
        Vec::new(),
        catalog.clone(),
        Arc::new(store),
        Arc::new(cerag_server::pipeline::LogNotifier),
        cerag_server::pipeline::PipelineOptions::new(mirrors),
    )
    .map_err(|e| e.to_string())?
    .with_permissions(catalog.clone())
    .with_audit(catalog))
}

/// `cerag server paths set|show|remove`: path-level rules inside a repository (SEC-025). Setting or
/// removing rules rebuilds the repository's audience indexes at its indexed HEAD before returning.
pub fn paths(op: &str, args: &[&str]) -> ExitCode {
    use cerag_authz::AuthzStore;
    let run = || -> Result<String, String> {
        let f = Flags::parse(args, &["--rules"])?;
        let repo_name = |f: &Flags| -> Result<cerag_connectors::RepoName, String> {
            let [name] = f.positional.as_slice() else {
                return Err(USAGE.into());
            };
            cerag_connectors::RepoName::parse(name).ok_or_else(|| format!("`{name}` is not host/owner/name"))
        };
        match op {
            "show" => {
                let catalog = catalog(&f.cfg)?;
                let all = catalog.path_rules().map_err(|e| e.0)?;
                let shown: Vec<_> = all
                    .into_iter()
                    .filter(|r| f.positional.is_empty() || f.positional.contains(&r.repo))
                    .collect();
                serde_json::to_string_pretty(&shown).map_err(|e| e.to_string())
            }
            "set" => {
                let repo = repo_name(&f)?;
                let file = f.one("rules").ok_or("--rules FILE is required")?;
                let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                let mut rules = cerag_authz::PathRules::parse(&text).map_err(|e| e.0)?;
                rules.source = file.to_string();
                rules.synced_at = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let r = admin_pipeline(&f.cfg)?.sync_path_rules(&repo, Some(&rules))?;
                Ok(format!(
                    "{} rules for {}; {} audience indexes built ({} removed); files per audience {:?} of {}",
                    rules.rules.len(),
                    rules.repo,
                    r.built.len(),
                    r.removed.len(),
                    r.built.iter().map(|a| a.files).collect::<Vec<_>>(),
                    r.whole_files
                ))
            }
            "remove" => {
                if !f.yes {
                    return Err(
                        "removing path rules opens every path to every reader of the repository; pass --yes"
                            .into(),
                    );
                }
                let repo = repo_name(&f)?;
                let r = admin_pipeline(&f.cfg)?.sync_path_rules(&repo, None)?;
                Ok(format!(
                    "rules removed; {} audience indexes removed",
                    r.removed.len()
                ))
            }
            _ => Err(USAGE.into()),
        }
    };
    match run() {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("cerag: {e}");
            ExitCode::from(2)
        }
    }
}

pub fn delete(what: &str, args: &[&str]) -> ExitCode {
    use cerag_authz::AuditLog;
    let run = || -> Result<cerag_server::governance::DeletionReport, String> {
        let f = Flags::parse(args, &["--audit-export"])?;
        if !f.yes {
            return Err("deletion cannot be undone; pass --yes".into());
        }
        let cfg = &f.cfg;
        match what {
            "repo" => {
                let [name] = f.positional.as_slice() else {
                    return Err(USAGE.into());
                };
                let repo = cerag_connectors::RepoName::parse(name)
                    .ok_or_else(|| format!("`{name}` is not host/owner/name"))?;
                admin_pipeline(cfg)?.forget(&repo, &admin())
            }
            "tenant" => {
                let out = f
                    .one("audit-export")
                    .ok_or("export the audit log first: --audit-export FILE")?;
                let catalog = catalog(cfg)?;
                let mut text = String::new();
                let mut cursor = 0;
                loop {
                    let page = catalog.read(cursor, 10_000)?;
                    let Some(last) = page.last() else { break };
                    cursor = last.seq;
                    for r in &page {
                        text.push_str(&serde_json::to_string(r).map_err(|e| e.to_string())?);
                        text.push('\n');
                    }
                }
                std::fs::write(out, &text).map_err(|e| format!("{out}: {e}"))?;
                let s3 = cerag_server::s3::S3::new(cfg.s3()?).map_err(|e| e.to_string())?;
                let cache = cfg.cache.dir.join(catalog.tenant_id());
                let mirrors = cfg.pipeline.as_ref().map(|p| p.mirrors.clone());
                let mut dirs: Vec<&Path> = vec![cache.as_path()];
                if let Some(m) = &mirrors {
                    dirs.push(m.as_path());
                }
                let tenant_id = catalog.tenant_id().to_string();
                let mut report = cerag_server::governance::delete_tenant(
                    &catalog,
                    Some(&s3),
                    &tenant_id,
                    &dirs,
                    &admin(),
                )?;
                report.note(&format!("audit log exported to {out} before deletion"));
                Ok(report)
            }
            _ => Err(USAGE.into()),
        }
    };
    match run() {
        Ok(r) => {
            println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag server break-glass grant|list|revoke`: time-limited operator access to repository content
/// (SEC-027). Every grant and revocation is audited, and so is every call made under a grant.
pub fn break_glass(op: &str, args: &[&str]) -> ExitCode {
    use cerag_authz::{AuditEvent, AuthzStore, Grant};
    let run = || -> Result<String, String> {
        let f = Flags::parse(
            args,
            &["--operator", "--reason", "--approved-by", "--ttl", "--repo"],
        )?;
        let catalog = catalog(&f.cfg)?;
        let now = cerag_catalog::catalog::now();
        match op {
            "grant" => {
                let operator = f.one("operator").ok_or("--operator ISSUER#SUBJECT is required")?;
                let reason = f.one("reason").ok_or("--reason is required")?;
                let by = f.one("approved-by").ok_or("--approved-by is required")?;
                let ttl: u64 = f
                    .one("ttl")
                    .map(str::parse)
                    .transpose()
                    .map_err(|e| format!("--ttl: {e}"))?
                    .unwrap_or(3600);
                if ttl > 86_400 {
                    return Err("break-glass grants last at most a day".into());
                }
                let id = format!(
                    "bg-{}",
                    &blake3::hash(format!("{operator}{reason}{now}").as_bytes()).to_hex()[..12]
                );
                let g = Grant {
                    id: id.clone(),
                    operator: operator.into(),
                    repos: f.all("repo"),
                    reason: reason.into(),
                    granted_by: by.into(),
                    expires_at: now + ttl,
                };
                catalog.put_grant(&g).map_err(|e| e.to_string())?;
                cerag_authz::audit::record(
                    &catalog,
                    AuditEvent {
                        actor: admin(),
                        action: "breakglass.grant".into(),
                        outcome: "ok".into(),
                        detail: serde_json::to_value(&g).unwrap_or_default(),
                        ..Default::default()
                    },
                );
                Ok(format!(
                    "granted {id} until {}",
                    cerag_git::iso_utc(g.expires_at as i64)
                ))
            }
            "list" => Ok(catalog
                .grants(now)
                .map_err(|e| e.to_string())?
                .iter()
                .map(|g| serde_json::to_string(g).unwrap_or_default())
                .collect::<Vec<_>>()
                .join("\n")),
            "revoke" => {
                let [id] = f.positional.as_slice() else {
                    return Err(USAGE.into());
                };
                let had = catalog.revoke_grant(id).map_err(|e| e.to_string())?;
                cerag_authz::audit::record(
                    &catalog,
                    AuditEvent {
                        actor: admin(),
                        action: "breakglass.revoke".into(),
                        outcome: if had { "ok" } else { "error" }.into(),
                        detail: serde_json::json!({ "grant": id }),
                        ..Default::default()
                    },
                );
                Ok(if had {
                    format!("revoked {id}")
                } else {
                    format!("no grant {id}")
                })
            }
            _ => Err(USAGE.into()),
        }
    };
    match run() {
        Ok(m) => {
            println!("{m}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag server compliance run|verify` (SEC-074): runs the control tests against the deployment,
/// writes the evidence bundle with the access review and anchors its digest in the audit log; or checks
/// a bundle against its manifest and the log. `run` exits non-zero when a check fails, after writing the
/// bundle, so a scheduler can alert on it.
pub fn compliance(op: &str, args: &[&str]) -> ExitCode {
    use cerag_server::compliance;
    let run = || -> Result<(String, bool), String> {
        let f = Flags::parse(
            args,
            &[
                "--out",
                "--controls",
                "--test-log",
                "--prev",
                "--days",
                "--max-acl-age-hours",
                "--max-grant-hours",
            ],
        )?;
        let catalog = catalog(&f.cfg)?;
        match op {
            "run" => {
                let out = f.one("out").ok_or("--out DIR is required")?;
                let read = |flag: &str| -> Result<Option<String>, String> {
                    f.one(flag)
                        .map(|p| std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}")))
                        .transpose()
                };
                let hours = |flag: &str, default: u64| -> Result<u64, String> {
                    f.one(flag)
                        .map(|v| v.parse::<u64>().map_err(|e| format!("--{flag}: {e}")))
                        .transpose()
                        .map(|v| v.map_or(default, |h| h * 3600))
                };
                let mut opts = compliance::Options::new(cerag_authz::audit::now_ms());
                opts.register = read("controls")?;
                opts.test_log = read("test-log")?;
                opts.max_acl_age_s = hours("max-acl-age-hours", opts.max_acl_age_s)?;
                opts.max_grant_s = hours("max-grant-hours", opts.max_grant_s)?;
                if let Some(d) = f.one("days") {
                    opts.period_ms = d.parse::<u64>().map_err(|e| format!("--days: {e}"))? * 86_400_000;
                }
                let prev = f
                    .one("prev")
                    .map(|d| compliance::verify_bundle(Path::new(d)).map(|m| m.digest))
                    .transpose()
                    .map_err(|e| format!("--prev: {e}"))?;
                let e = compliance::gather(catalog.tenant_id(), &catalog, &catalog, &catalog, &opts)?;
                let m = compliance::write_bundle(Path::new(out), &e, prev)?;
                compliance::record_run(&catalog, &admin(), &m)?;
                let mut lines = vec![format!(
                    "compliance evidence written to {out}: digest {} (recorded in the audit log)",
                    m.digest
                )];
                for c in &e.checks {
                    lines.push(format!("  {:<18} {:?}: {}", c.id, c.outcome, c.detail));
                    for x in &c.findings {
                        lines.push(format!("      {x}"));
                    }
                }
                lines.push(format!(
                    "access review: {} repositories, {} readers, {} break-glass grants in force",
                    e.access.repos.len(),
                    e.access.readers.len(),
                    e.access.grants.len()
                ));
                Ok((lines.join("\n"), e.passed()))
            }
            "verify" => {
                let dir = f.positional.first().ok_or_else(|| USAGE.to_string())?;
                let m = compliance::verify_bundle(Path::new(dir))?;
                if !compliance::anchored(&catalog, &m)? {
                    return Err(format!(
                        "{dir} matches its manifest, but the audit log has no record of digest {}",
                        m.digest
                    ));
                }
                Ok((
                    format!(
                        "{dir}: every file matches the manifest, and digest {} is recorded in the audit log",
                        m.digest
                    ),
                    true,
                ))
            }
            _ => Err(USAGE.into()),
        }
    };
    match run() {
        Ok((m, ok)) => {
            println!("{m}");
            if ok { ExitCode::SUCCESS } else { ExitCode::from(2) }
        }
        Err(e) => fail(e),
    }
}
