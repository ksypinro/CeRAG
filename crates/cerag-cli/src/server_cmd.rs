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
       cerag server keys rewrap --config FILE --to NEW_KMS_KEY_REF";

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
        let catalog = catalog(&cfg)?;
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
        let pipeline = Arc::new(
            Pipeline::new(
                bus.clone(),
                connectors.clone(),
                Arc::new(catalog),
                Arc::new(store),
                Arc::new(LogNotifier),
                opts,
            )
            .map_err(|e| e.to_string())?,
        );
        let repos = p
            .repos
            .iter()
            .map(|r| cerag_connectors::RepoName::parse(r).ok_or_else(|| format!("bad repository name `{r}`")))
            .collect::<Result<Vec<_>, _>>()?;
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _workers = pipeline.run(stop.clone());
        let _reconciler = pipeline.reconcile_every(
            repos,
            std::time::Duration::from_secs(p.reconcile_secs.max(10)),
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
        let mut c = cerag_server::pg::client(&cfg.postgres_url()?).map_err(|e| e.to_string())?;
        cerag_server::pg::migrate(&mut c).map_err(|e| e.to_string())
    };
    match run() {
        Ok(v) => {
            println!("catalogue schema at version {v}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag server gc --config FILE`: one garbage collection over the Postgres catalogue and object
/// storage, with the file's retention policy.
pub fn gc(args: &[&str]) -> ExitCode {
    let run = || -> Result<cerag_catalog::GcReport, String> {
        let (cfg, _) = options(args)?;
        let catalog = catalog(&cfg)?;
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
