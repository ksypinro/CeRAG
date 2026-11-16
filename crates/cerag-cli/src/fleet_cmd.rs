//! `cerag server node` and `cerag server fleet …` (BP-26): a query node, the shard map, the package
//! catalogue and the capacity model.

use crate::index_cmd::fail;
use cerag_catalog::CatalogStore;
use cerag_catalog::packages;
use cerag_server::config::ServerConfig;
use cerag_server::fleet::capacity::{self, NodeProfile, Workload};
use cerag_server::fleet::cold::ColdTier;
use cerag_server::fleet::hotset::HotSet;
use cerag_server::fleet::node::{NodeTenant, QueryNode};
use cerag_server::fleet::shard::{ShardMap, heads, units};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

const USAGE: &str = "usage: cerag server node --config FILE
       cerag server fleet status --config FILE
       cerag server fleet packages sync --config FILE [--repo NAME]...
       cerag server fleet packages find ECOSYSTEM NAME --config FILE [--version V]
       cerag server fleet capacity [--repos N] [--files N] [--qps Q] [--hot SHARE] [--warm SHARE]
                                   [--replicas R] [--node-qps Q] [--utilisation U]";

/// Values by flag name, each flag possibly repeated.
type Values = BTreeMap<String, Vec<String>>;

/// `--name value` pairs, repeated flags collected, and positionals.
fn parse(args: &[&str]) -> Result<(Values, Vec<String>), String> {
    let mut values: Values = BTreeMap::new();
    let mut positional = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if let Some(name) = a.strip_prefix("--") {
            let v = it
                .next()
                .ok_or_else(|| format!("--{name} needs a value\n{USAGE}"))?;
            values.entry(name.to_string()).or_default().push(v.to_string());
        } else {
            positional.push(a.to_string());
        }
    }
    Ok((values, positional))
}

fn config(values: &Values) -> Result<ServerConfig, String> {
    let path = values
        .get("config")
        .and_then(|v| v.last())
        .ok_or_else(|| format!("--config FILE is required\n{USAGE}"))?;
    ServerConfig::load(Path::new(path))
}

fn num<T: std::str::FromStr>(values: &Values, k: &str, default: T) -> Result<T, String> {
    match values.get(k).and_then(|v| v.last()) {
        None => Ok(default),
        Some(v) => v.parse().map_err(|_| format!("--{k} takes a number")),
    }
}

/// `cerag server node --config FILE`: serves this process's node (`[fleet] node`) for the tenant.
pub fn node(args: &[&str]) -> ExitCode {
    let go = || -> Result<(), String> {
        let (values, _) = parse(args)?;
        let cfg = config(&values)?;
        let fleet = cfg
            .fleet
            .clone()
            .ok_or("the configuration has no [fleet] section")?;
        // CERAG_NODE_NAME (a pod's name) overrides the file, so one configuration serves every node.
        let name = std::env::var("CERAG_NODE_NAME")
            .ok()
            .filter(|n| !n.is_empty())
            .or(fleet.node.clone())
            .ok_or("[fleet] node (or CERAG_NODE_NAME) names this process's node")?;
        let addr: std::net::SocketAddr = fleet.listen.parse().map_err(|e| format!("[fleet] listen: {e}"))?;
        // Without permissions every caller reads everything: loopback only (SEC-022).
        if cfg.auth.is_none() && !addr.ip().is_loopback() {
            return Err(
                "a node on a non-loopback address needs [auth] (permissions are checked per shard)".into(),
            );
        }
        let key = cfg.node_key()?;
        let catalog = Arc::new(cfg.catalog()?);
        let tenant = catalog.tenant_id().to_string();
        let (origin, data_key) = cfg.origin(&tenant)?;
        let cold = ColdTier::new(&tenant, Arc::new(origin), Some(data_key), cfg.cold_options());
        let resolver = cfg.auth.as_ref().map(|_| {
            Arc::new(cerag_authz::Resolver::new(
                catalog.clone() as Arc<dyn cerag_authz::AuthzStore>,
                std::time::Duration::from_secs(60),
            ))
        });
        let node = Arc::new(QueryNode::new(&name));
        node.add_tenant(
            &tenant,
            NodeTenant {
                catalog: catalog.clone(),
                cold: Arc::new(cold),
                resolver,
                hot: Arc::new(HotSet::default()),
            },
        );
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind(addr)
                .await
                .map_err(|e| format!("{addr}: {e}"))?;
            eprintln!(
                "cerag: query node {name} serving tenant {} at http://{}{}",
                cfg.tenant.name,
                listener.local_addr().map_err(|e| e.to_string())?,
                cerag_server::fleet::node::CALL_PATH
            );
            cerag_server::fleet::node::serve(node, key, listener, std::future::pending())
                .await
                .map_err(|e| e.to_string())
        })
    };
    match go() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag server fleet …`.
pub fn fleet(args: &[&str]) -> ExitCode {
    let r = match args {
        ["status", rest @ ..] => status(rest),
        ["packages", "sync", rest @ ..] => sync(rest),
        ["packages", "find", rest @ ..] => find(rest),
        ["capacity", rest @ ..] => plan(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// Units per node, primary and replica, over every repository's `HEAD`.
fn status(args: &[&str]) -> Result<(), String> {
    let (values, _) = parse(args)?;
    let cfg = config(&values)?;
    let fleet = cfg
        .fleet
        .clone()
        .ok_or("the configuration has no [fleet] section")?;
    let catalog = cfg.catalog()?;
    let map = ShardMap::new(
        fleet.nodes.iter().map(|n| n.name.clone()).collect(),
        fleet.replicas,
    );
    let repos = catalog.repos().map_err(|e| e.to_string())?;
    let gens = heads(&catalog, &repos).map_err(|e| e.to_string())?;
    let mut per: BTreeMap<String, (u64, u64, u64)> =
        map.nodes().iter().map(|n| (n.clone(), (0, 0, 0))).collect();
    let mut total = 0;
    for g in &gens {
        for u in units(g) {
            total += 1;
            for (i, n) in map.owners(&u).iter().enumerate() {
                let e = per.entry(n.to_string()).or_default();
                if i == 0 {
                    e.0 += 1;
                    e.2 += g.stats.files / u64::from(u.of.max(1));
                } else {
                    e.1 += 1;
                }
            }
        }
    }
    let out = serde_json::json!({
        "repos": gens.len(),
        "units": total,
        "replicas": fleet.replicas,
        "nodes": per.iter().map(|(n, (p, r, f))| serde_json::json!({
            "node": n, "primary_units": p, "replica_units": r, "primary_files": f,
            "region": fleet.nodes.iter().find(|x| &x.name == n).map(|x| x.region.clone()),
        })).collect::<Vec<_>>(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// Re-derives the package catalogue from each repository's `HEAD`, its mirror's tags and the
/// registry file.
fn sync(args: &[&str]) -> Result<(), String> {
    let (values, _) = parse(args)?;
    let cfg = config(&values)?;
    let catalog = cfg.catalog()?;
    let store = cfg.store(catalog.tenant_id())?;
    let registry = cfg.registry()?;
    let named = values.get("repo").cloned().unwrap_or_default();
    let repos = if named.is_empty() {
        catalog.repos().map_err(|e| e.to_string())?
    } else {
        named
    };
    let mut out = Vec::new();
    for g in heads(&catalog, &repos).map_err(|e| e.to_string())? {
        // Tags come from the pipeline's mirror, when this host has one.
        let refs = cfg
            .pipeline
            .as_ref()
            .map(|p| {
                let mut path = p.mirrors.clone();
                let parts: Vec<&str> = g.repo.splitn(3, '/').collect();
                if let [host, owner, name] = parts.as_slice() {
                    path = path.join(host).join(owner).join(format!("{name}.git"));
                }
                path
            })
            .and_then(|p| cerag_git::Repo::open(p).ok())
            .and_then(|m| m.refs().ok())
            .unwrap_or_default();
        let n = packages::sync(&store, &catalog, &g, &refs, &registry).map_err(|e| e.to_string())?;
        out.push(serde_json::json!({"repo": g.repo, "records": n}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// A package's records and how a version resolves.
fn find(args: &[&str]) -> Result<(), String> {
    let (values, positional) = parse(args)?;
    let [eco, name] = positional.as_slice() else {
        return Err(USAGE.to_string());
    };
    let cfg = config(&values)?;
    let catalog = cfg.catalog()?;
    let records = catalog
        .packages(eco, &packages::normalise_name(eco, name))
        .map_err(|e| e.to_string())?;
    let version = values.get("version").and_then(|v| v.last()).map(String::as_str);
    let resolution = packages::resolve(&catalog, eco, name, version, &|_| true).map_err(|e| e.to_string())?;
    let out = serde_json::json!({ "records": records, "resolution": resolution });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

/// The capacity model.
fn plan(args: &[&str]) -> Result<(), String> {
    let (values, _) = parse(args)?;
    let d = Workload::default();
    let w = Workload {
        repos: num(&values, "repos", d.repos)?,
        files: num(&values, "files", d.files)?,
        peak_qps: num(&values, "qps", d.peak_qps)?,
        hot_share: num(&values, "hot", d.hot_share)?,
        warm_share: num(&values, "warm", d.warm_share)?,
    };
    let n = NodeProfile {
        qps: num(&values, "node-qps", NodeProfile::default().qps)?,
        ..Default::default()
    };
    let p = capacity::plan(
        &w,
        &n,
        num(&values, "replicas", 2)?,
        num(&values, "utilisation", 0.6)?,
    );
    let out = serde_json::json!({ "workload": w, "node": n, "plan": p });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}
