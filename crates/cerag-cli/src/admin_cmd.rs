//! `cerag server admin …`: operating a tenant's index (BP-25, NFR-062). Status with watermarks, pause
//! and resume, re-index, rollback by version, canaries, the audit sampler, and side-by-side
//! migrations. Garbage collection is `cerag server gc`; the repository quota is `[pipeline]
//! max_repos`. Every change is written to the tenant's audit log.

use crate::index_cmd::fail;
use cerag_authz::AuditEvent;
use cerag_catalog::CatalogStore;
use cerag_catalog::canary::{Canary, Mode};
use cerag_catalog::migrate::{self, Migration, Selector};
use cerag_connectors::RepoName;
use cerag_server::config::{ServerConfig, TenantStore};
use cerag_server::ops;
use cerag_server::pipeline::{Pipeline, PipelineOptions, Priority, Work};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: cerag server admin status --config FILE [--repo NAME]...
       cerag server admin pause|resume REPO --config FILE [--reason TEXT]
       cerag server admin reindex REPO --config FILE
       cerag server admin rollback --config FILE (--extractor SET | --model NAME=VERSION | --config-hash HASH)
                                   [--repo NAME]... [--dry-run]
       cerag server admin canary add REPO --config FILE --name N --query Q --expect PATH... [--symbol] [--top-k K]
       cerag server admin canary list|run REPO --config FILE
       cerag server admin canary remove REPO NAME --config FILE
       cerag server admin audit REPO --config FILE [--files N]
       cerag server admin migrate plan|build|compare|switch|abort --config FILE --id ID [--repo NAME]...
                                   [--config-hash HASH] [--files-per-sec N] [--budget N] [--pause-ms N] [--query Q]...";

struct Args {
    cfg: ServerConfig,
    values: BTreeMap<String, Vec<String>>,
    flags: Vec<String>,
    positional: Vec<String>,
}

impl Args {
    fn parse(argv: &[&str]) -> Result<Self, String> {
        const VALUES: &[&str] = &[
            "--repo",
            "--reason",
            "--extractor",
            "--model",
            "--config-hash",
            "--name",
            "--query",
            "--expect",
            "--top-k",
            "--files",
            "--id",
            "--files-per-sec",
            "--budget",
            "--pause-ms",
        ];
        const FLAGS: &[&str] = &["--dry-run", "--symbol"];
        let (mut config, mut values, mut flags, mut positional) = (
            None,
            BTreeMap::<String, Vec<String>>::new(),
            Vec::new(),
            Vec::new(),
        );
        let mut it = argv.iter();
        while let Some(a) = it.next() {
            match *a {
                "--config" => config = it.next().copied(),
                f if VALUES.contains(&f) => {
                    let v = it.next().ok_or_else(|| format!("{f} needs a value"))?;
                    values
                        .entry(f.trim_start_matches('-').to_string())
                        .or_default()
                        .push(v.to_string());
                }
                f if FLAGS.contains(&f) => flags.push(f.trim_start_matches('-').to_string()),
                f if f.starts_with("--") => return Err(format!("unexpected argument `{f}`\n{USAGE}")),
                p => positional.push(p.to_string()),
            }
        }
        let path = config.ok_or_else(|| format!("--config FILE is required\n{USAGE}"))?;
        Ok(Self {
            cfg: ServerConfig::load(Path::new(path))?,
            values,
            flags,
            positional,
        })
    }

    fn one(&self, k: &str) -> Option<&str> {
        self.values.get(k).and_then(|v| v.last()).map(String::as_str)
    }

    fn all(&self, k: &str) -> Vec<String> {
        self.values.get(k).cloned().unwrap_or_default()
    }

    fn flag(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }

    fn num<T: std::str::FromStr>(&self, k: &str, default: T) -> Result<T, String> {
        match self.one(k) {
            None => Ok(default),
            Some(v) => v.parse().map_err(|_| format!("--{k} takes a number")),
        }
    }

    fn repo(&self) -> Result<RepoName, String> {
        let name = self.positional.first().ok_or_else(|| USAGE.to_string())?;
        RepoName::parse(name).ok_or_else(|| format!("`{name}` is not host/owner/name"))
    }
}

/// The tenant's catalogue and a pipeline handle over it (no workers run). Commands that read
/// segments open the tenant's store on demand, so the others need no object-storage credentials.
struct Admin {
    catalog: Arc<cerag_server::pg::PgCatalog>,
    pipeline: Pipeline<cerag_cas::MemoryStore>,
    cfg: ServerConfig,
}

fn options(cfg: &ServerConfig) -> PipelineOptions {
    let p = cfg.pipeline.clone();
    let mut opts = PipelineOptions::new(
        p.as_ref()
            .map(|p| p.mirrors.clone())
            .unwrap_or_else(|| std::env::temp_dir().join("cerag-no-mirrors")),
    );
    if let Some(p) = &p {
        opts.freshness = p.freshness;
        opts.max_repos = p.max_repos;
    }
    opts.isolation = crate::index_cmd::parse_isolation();
    opts
}

impl Admin {
    fn open(cfg: ServerConfig) -> Result<Self, String> {
        let catalog = Arc::new(cfg.catalog()?);
        let pipeline = Pipeline::new(
            Arc::new(cerag_server::bus::MemoryBus::new()),
            Vec::new(),
            catalog.clone(),
            Arc::new(cerag_cas::MemoryStore::new()),
            Arc::new(cerag_server::pipeline::LogNotifier),
            options(&cfg),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            catalog,
            pipeline,
            cfg,
        })
    }

    /// A pipeline handle over the tenant's segment store.
    fn full(&self) -> Result<Pipeline<TenantStore>, String> {
        let store = self.cfg.store(self.catalog.tenant_id())?;
        Pipeline::new(
            Arc::new(cerag_server::bus::MemoryBus::new()),
            Vec::new(),
            self.catalog.clone(),
            Arc::new(store),
            Arc::new(cerag_server::pipeline::LogNotifier),
            options(&self.cfg),
        )
        .map_err(|e| e.to_string())
    }

    fn audit(&self, action: &str, target: Option<&str>, detail: serde_json::Value) {
        cerag_authz::audit::record(
            self.catalog.as_ref(),
            AuditEvent {
                actor: format!(
                    "admin:{}",
                    std::env::var("USER").unwrap_or_else(|_| "unknown".into())
                ),
                action: format!("admin.{action}"),
                target: target.map(String::from),
                outcome: "ok".into(),
                detail,
                ..Default::default()
            },
        );
    }

    fn repos(&self, named: &[String]) -> Result<Vec<RepoName>, String> {
        let names: Vec<String> = if !named.is_empty() {
            named.to_vec()
        } else {
            self.catalog.repos().map_err(|e| e.to_string())?
        };
        Ok(names.iter().filter_map(|n| RepoName::parse(n)).collect())
    }
}

fn print(v: &impl serde::Serialize) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

/// Dispatches `cerag server admin …`.
pub fn admin(argv: &[&str]) -> ExitCode {
    match run(argv) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

fn run(argv: &[&str]) -> Result<(), String> {
    let (op, rest) = argv.split_first().ok_or(USAGE)?;
    match *op {
        "canary" | "migrate" => {
            let (sub, rest) = rest.split_first().ok_or(USAGE)?;
            let a = Args::parse(rest)?;
            let admin = Admin::open(a.cfg.clone())?;
            if *op == "canary" {
                canary(&admin, sub, &a)
            } else {
                migration(&admin, sub, &a)
            }
        }
        _ => {
            let a = Args::parse(rest)?;
            let admin = Admin::open(a.cfg.clone())?;
            match *op {
                "status" => status(&admin, &a),
                "pause" => {
                    let r = a.repo()?.catalog_name();
                    let reason = a.one("reason").unwrap_or("paused by an operator");
                    admin.pipeline.pause(&r, reason)?;
                    admin.audit("pause", Some(&r), serde_json::json!({ "reason": reason }));
                    println!("paused {r}: index work waits until `admin resume`");
                    Ok(())
                }
                "resume" => {
                    let r = a.repo()?.catalog_name();
                    let was = admin.pipeline.resume(&r)?;
                    admin.audit("resume", Some(&r), serde_json::json!({ "was_paused": was }));
                    println!(
                        "{}",
                        if was {
                            format!("resumed {r}")
                        } else {
                            format!("{r} was not paused")
                        }
                    );
                    Ok(())
                }
                "reindex" => reindex(&admin, &a),
                "rollback" => rollback(&admin, &a),
                "audit" => {
                    let repo = a.repo()?;
                    let r = admin.full()?.audit_sample(
                        &repo,
                        a.num("files", 50)?,
                        cerag_catalog::catalog::now(),
                    )?;
                    admin.audit(
                        "audit",
                        Some(&repo.catalog_name()),
                        serde_json::json!({ "files": r.files, "mismatches": r.mismatches.len() }),
                    );
                    print(&r);
                    if r.clean() {
                        Ok(())
                    } else {
                        Err(format!("{} segments differ", r.mismatches.len()))
                    }
                }
                _ => Err(USAGE.into()),
            }
        }
    }
}

fn status(admin: &Admin, a: &Args) -> Result<(), String> {
    let mut out = Vec::new();
    for repo in admin.repos(&a.all("repo"))? {
        let name = repo.catalog_name();
        let c = admin.catalog.as_ref();
        let paused = c.meta(&name, ops::PAUSED).map_err(|e| e.to_string())?;
        let poison: Vec<serde_json::Value> = c
            .metas(&name, ops::POISON)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(k, v)| serde_json::json!({ "commit": &k[ops::POISON.len()..], "record": serde_json::from_str::<serde_json::Value>(&v).unwrap_or_default() }))
            .collect();
        let canaries: Vec<serde_json::Value> = c
            .metas(&name, ops::CANARY_STATUS)
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|(_, v)| serde_json::from_str(&v).unwrap_or_default())
            .collect();
        out.push(serde_json::json!({
            "repo": name,
            "paused": paused,
            "watermarks": admin.pipeline.watermarks(&repo)?,
            "poison": poison,
            "canaries": canaries,
        }));
    }
    let max = admin.cfg.pipeline.as_ref().and_then(|p| p.max_repos);
    print(
        &serde_json::json!({ "repositories": out, "quota": { "max_repos": max, "indexed": admin.catalog.repos().map_err(|e| e.to_string())?.len() } }),
    );
    Ok(())
}

fn reindex(admin: &Admin, a: &Args) -> Result<(), String> {
    let repo = a.repo()?;
    let nats = admin
        .cfg
        .pipeline
        .as_ref()
        .map(|p| p.nats.clone())
        .ok_or("the configuration has no [pipeline] section")?;
    if nats == "memory" {
        return Err("the pipeline runs its bus in process; restart it or wait for reconciliation".into());
    }
    let bus = Arc::new(cerag_server::jetstream::JetStream::connect(&nats).map_err(|e| e.to_string())?);
    let w = Work::Reconcile {
        repo: repo.clone(),
        observed_ms: cerag_catalog::catalog::now() * 1000,
    };
    let data = serde_json::to_vec(&w).map_err(|e| e.to_string())?;
    use cerag_server::bus::Bus;
    bus.publish(
        &cerag_server::pipeline::work_subject(Priority::Interactive, &w),
        &w.dedup_id(),
        &data,
    )
    .map_err(|e| e.to_string())?;
    admin.audit("reindex", Some(&repo.catalog_name()), serde_json::json!({}));
    println!("queued a reconciliation of {repo} at interactive priority");
    Ok(())
}

fn rollback(admin: &Admin, a: &Args) -> Result<(), String> {
    let sel = match (a.one("extractor"), a.one("model"), a.one("config-hash")) {
        (Some(e), None, None) => Selector::Extractor(e.into()),
        (None, Some(m), None) => {
            let (n, v) = m.split_once('=').ok_or("--model takes NAME=VERSION")?;
            Selector::Model(n.into(), v.into())
        }
        (None, None, Some(c)) => Selector::Config(c.into()),
        _ => {
            return Err(format!(
                "name exactly one of --extractor, --model, --config-hash\n{USAGE}"
            ));
        }
    };
    let dry = a.flag("dry-run");
    let t = std::time::Instant::now();
    let r =
        migrate::rollback(admin.catalog.as_ref(), &a.all("repo"), &sel, dry).map_err(|e| e.to_string())?;
    if !dry {
        admin.audit("rollback", None, serde_json::json!({ "selector": sel, "moved": r.moves.len(), "stuck": r.stuck.len(), "conflicts": r.conflicts.len() }));
    }
    print(&r);
    eprintln!(
        "{} {} refs in {:?}; {} without an earlier generation; {} lost a race (run again)",
        if dry { "would move" } else { "moved" },
        r.moves.len(),
        t.elapsed(),
        r.stuck.len(),
        r.conflicts.len()
    );
    Ok(())
}

fn canary(admin: &Admin, sub: &str, a: &Args) -> Result<(), String> {
    let repo = a.repo()?.catalog_name();
    let c = admin.catalog.as_ref();
    match sub {
        "add" => {
            let can = Canary {
                name: a.one("name").ok_or("--name is required")?.into(),
                query: a.one("query").ok_or("--query is required")?.into(),
                mode: if a.flag("symbol") {
                    Mode::Symbol
                } else {
                    Mode::Ranked
                },
                expect: a.all("expect"),
                top_k: a.num("top-k", 10)?,
            };
            if can.expect.is_empty() {
                return Err("--expect PATH is required (one or more)".into());
            }
            c.put_meta(
                &repo,
                &format!("{}{}", ops::CANARY, can.name),
                &serde_json::to_string(&can).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            admin.audit(
                "canary.add",
                Some(&repo),
                serde_json::to_value(&can).unwrap_or_default(),
            );
            println!("canary {} added to {repo}", can.name);
            Ok(())
        }
        "list" => {
            print(&admin.pipeline.canaries(&repo)?);
            Ok(())
        }
        "remove" => {
            let name = a.positional.get(1).ok_or(USAGE)?;
            let had = c
                .delete_meta(&repo, &format!("{}{name}", ops::CANARY))
                .map_err(|e| e.to_string())?;
            c.delete_meta(&repo, &format!("{}{name}", ops::CANARY_STATUS))
                .map_err(|e| e.to_string())?;
            admin.audit("canary.remove", Some(&repo), serde_json::json!({ "name": name }));
            println!(
                "{}",
                if had {
                    format!("removed {name}")
                } else {
                    format!("no canary {name}")
                }
            );
            Ok(())
        }
        "run" => {
            let st = c
                .resolve(&repo, "HEAD")
                .map_err(|e| e.to_string())?
                .ok_or("no HEAD generation")?;
            let rec = c
                .generation(&st.generation)
                .map_err(|e| e.to_string())?
                .ok_or("generation missing")?;
            let out = admin.full()?.run_canaries(&repo, &rec);
            print(&out);
            if out.iter().all(|o| o.passed) {
                Ok(())
            } else {
                Err("a canary failed".into())
            }
        }
        _ => Err(USAGE.into()),
    }
}

fn migration(admin: &Admin, sub: &str, a: &Args) -> Result<(), String> {
    let id = a.one("id").ok_or("--id is required")?;
    let m = Migration {
        id: id.into(),
        repos: a.all("repo"),
        config_hash: a.one("config-hash").unwrap_or("pipeline").into(),
        files_per_sec: a.num("files-per-sec", 200.0)?,
    };
    let c = admin.catalog.as_ref();
    match sub {
        "plan" => {
            print(&migrate::estimate(c, &m).map_err(|e| e.to_string())?);
            Ok(())
        }
        "build" => {
            let mirrors = admin
                .cfg
                .pipeline
                .as_ref()
                .map(|p| p.mirrors.clone())
                .ok_or("the configuration has no [pipeline] section")?;
            let opener = |name: &str| {
                let r = RepoName::parse(name)?;
                let mut p = mirrors.join(&r.host);
                for part in r.owner.split('/') {
                    p = p.join(part);
                }
                cerag_git::Repo::open(p.join(format!("{}.git", r.name))).ok()
            };
            let iso = crate::index_cmd::parse_isolation();
            let full = admin.full()?;
            let b = migrate::build(
                full.store().as_ref(),
                c,
                &m,
                &opener,
                &iso,
                a.num("budget", 10)?,
                std::time::Duration::from_millis(a.num("pause-ms", 1000)?),
            )
            .map_err(|e| e.to_string())?;
            admin.audit("migrate.build", None, serde_json::json!({ "id": id, "built": b.built.len(), "remaining": b.remaining, "failed": b.failed.len() }));
            print(&b);
            Ok(())
        }
        "compare" => {
            let queries: Vec<(String, Mode)> =
                a.all("query").into_iter().map(|q| (q, Mode::Ranked)).collect();
            let mut out = Vec::new();
            let full = admin.full()?;
            for (repo, r, cur, cand) in migrate::pairs(c, &m).map_err(|e| e.to_string())? {
                let mut qs = queries.clone();
                for can in admin.pipeline.canaries(&repo)? {
                    qs.push((can.query, can.mode));
                }
                let s = cerag_catalog::canary::shadow(full.store().as_ref(), &cur, &cand, &qs, 10, 0.8)
                    .map_err(|e| e.to_string())?;
                out.push(serde_json::json!({ "repo": repo, "ref": r, "shadow": s }));
            }
            print(&out);
            Ok(())
        }
        "switch" => {
            let s = migrate::switch(c, &m).map_err(|e| e.to_string())?;
            admin.audit(
                "migrate.switch",
                None,
                serde_json::json!({ "id": id, "moved": s.moves.len(), "stale": s.stale.len() }),
            );
            print(&s);
            Ok(())
        }
        "abort" => {
            let n = migrate::abort(c, &m).map_err(|e| e.to_string())?;
            admin.audit(
                "migrate.abort",
                None,
                serde_json::json!({ "id": id, "removed": n }),
            );
            println!("removed {n} candidate refs");
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}
