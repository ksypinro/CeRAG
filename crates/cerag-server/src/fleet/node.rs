//! Query nodes (BP-26, INC-043, NFR-003, NFR-033): stateless servers of shards from object storage.
//!
//! A node holds nothing that cannot be rebuilt: generation records (immutable) and decoded shards are
//! caches, and its disk is the cold tier's cache. Any node can answer for any unit; the shard map only
//! decides which nodes are asked first, so their caches stay warm.
//!
//! **Access in each shard (INC-043).** A request names the caller, and the node resolves the caller's
//! read scope itself from the tenant's mirrored permissions before reading anything. A repository the
//! caller may not read gives the same answer as one that does not exist. Requests between nodes are
//! authenticated with a shared key (HMAC-SHA256 over the time and body), so a caller cannot be forged.

use super::cold::{ColdTier, Prewarmed, Tier};
use super::hotset::{HotSet, Kind};
use super::shard::Unit;
use cerag_authz::{Identity, ReadScope, Resolver};
use cerag_cas::SegmentKey;
use cerag_catalog::packages::normalise_name;
use cerag_catalog::{CatalogStore, GenerationRecord};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

/// How a query searches.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueryMode {
    /// Ranked full-text search.
    #[default]
    Ranked,
    /// Symbol-name search.
    Symbol,
}

/// One result, naming its repository and commit (INC-041).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FleetHit {
    /// Repository.
    pub repo: String,
    /// Commit.
    pub commit: String,
    /// Path.
    pub path: String,
    /// First line.
    pub start_line: u32,
    /// Last line.
    pub end_line: u32,
    /// Score within its shard.
    pub score: f64,
    /// The matched or enclosing symbol's qualified name.
    pub symbol: Option<String>,
}

/// Search a batch of units: every unit the federation sends this node for one query.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchRequest {
    /// Tenant.
    pub tenant: String,
    /// The caller; `None` only for internal work on nodes without permissions configured.
    pub caller: Option<Identity>,
    /// The units.
    pub units: Vec<Unit>,
    /// Query.
    pub query: String,
    /// Mode.
    pub mode: QueryMode,
    /// Results wanted.
    pub k: usize,
    /// Only paths under this prefix (a package root).
    #[serde(default)]
    pub under: Option<String>,
}

/// What uses a package in one repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsagesRequest {
    /// Tenant.
    pub tenant: String,
    /// Caller.
    pub caller: Option<Identity>,
    /// Repository.
    pub repo: String,
    /// Its generation.
    pub generation: String,
    /// Ecosystem.
    pub ecosystem: String,
    /// Package.
    pub package: String,
    /// Only files that also mention this symbol.
    #[serde(default)]
    pub symbol: Option<String>,
}

/// How a repository uses a package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageKind {
    /// A manifest or lockfile declares it.
    Dependency,
    /// A file imports it.
    Import,
}

/// One use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Repository.
    pub repo: String,
    /// Commit.
    pub commit: String,
    /// Kind.
    pub kind: UsageKind,
    /// File.
    pub path: String,
    /// Line (0 when unknown).
    pub line: u32,
    /// The import specifier, or the declared requirement.
    pub detail: String,
    /// The version the repository depends on, when declared or locked.
    pub version: Option<String>,
}

/// A call to a node.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum NodeRequest {
    /// Search a unit.
    Search(SearchRequest),
    /// Uses of a package in a repository.
    Usages(UsagesRequest),
    /// Pre-warm a ref's generation.
    Prewarm {
        /// Tenant.
        tenant: String,
        /// Repository.
        repo: String,
        /// Catalogue ref.
        ref_name: String,
        /// Into memory too.
        memory: bool,
    },
}

/// A node's answer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum NodeResponse {
    /// Hits, best first, and where the shards were read from.
    Hits {
        /// Hits.
        hits: Vec<FleetHit>,
        /// The slowest level any shard came from.
        tier: Tier,
        /// Units not searched before the deadline (`repo#index/of`).
        #[serde(default)]
        skipped: Vec<String>,
    },
    /// Uses.
    Usages {
        /// Uses.
        usages: Vec<Usage>,
    },
    /// Pre-warmed.
    Prewarmed(Prewarmed),
}

/// Why a call failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "error", content = "detail", rename_all = "snake_case")]
pub enum NodeError {
    /// No such tenant, repository or generation, or not readable by the caller.
    NotFound,
    /// The deadline passed.
    Timeout,
    /// The node is shedding load.
    Overloaded,
    /// Anything else.
    Failed(String),
}

impl std::fmt::Display for NodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NodeError::NotFound => f.write_str("not found"),
            NodeError::Timeout => f.write_str("timed out"),
            NodeError::Overloaded => f.write_str("overloaded"),
            NodeError::Failed(e) => f.write_str(e),
        }
    }
}

/// Something that answers node calls: a node in this process, or one over HTTP.
pub trait ShardService: Send + Sync {
    /// Answers within `timeout`.
    fn call(&self, req: &NodeRequest, timeout: Duration) -> Result<NodeResponse, NodeError>;
}

/// Latencies in exponential buckets (microseconds), for objectives (NFR-001, NFR-093).
#[derive(Debug)]
pub struct Latencies {
    buckets: [AtomicU64; 40],
}

impl Default for Latencies {
    fn default() -> Self {
        Self {
            buckets: std::array::from_fn(|_| AtomicU64::new(0)),
        }
    }
}

fn bucket_bound(i: usize) -> u64 {
    // 10 µs × 1.5^i: up to about 11 minutes.
    (10.0 * 1.5f64.powi(i as i32)) as u64
}

impl Latencies {
    /// Records one.
    pub fn record(&self, d: Duration) {
        let us = d.as_micros() as u64;
        let i = (0..self.buckets.len())
            .find(|i| us <= bucket_bound(*i))
            .unwrap_or(self.buckets.len() - 1);
        self.buckets[i].fetch_add(1, Ordering::Relaxed);
    }

    /// Samples recorded.
    pub fn count(&self) -> u64 {
        self.buckets.iter().map(|b| b.load(Ordering::Relaxed)).sum()
    }

    /// The `q` quantile (0..1), as its bucket's upper bound; `None` when empty.
    pub fn quantile(&self, q: f64) -> Option<Duration> {
        let n = self.count();
        if n == 0 {
            return None;
        }
        let target = ((n as f64) * q).ceil().max(1.0) as u64;
        let mut seen = 0;
        for (i, b) in self.buckets.iter().enumerate() {
            seen += b.load(Ordering::Relaxed);
            if seen >= target {
                return Some(Duration::from_micros(bucket_bound(i)));
            }
        }
        None
    }
}

/// A node's counters.
#[derive(Debug, Default)]
pub struct NodeStats {
    /// Calls answered.
    pub calls: AtomicU64,
    /// Calls refused for access (counted as not found).
    pub denied: AtomicU64,
    /// Calls that read from object storage: cold (NFR-093).
    pub cold: Latencies,
    /// Calls served from disk or memory: warm.
    pub warm: Latencies,
}

/// What a node serves for one tenant.
pub struct NodeTenant {
    /// The tenant's catalogue.
    pub catalog: Arc<dyn CatalogStore>,
    /// Its cold tier on this node.
    pub cold: Arc<ColdTier>,
    /// Its permissions; `None` serves everything (local mode, tests).
    pub resolver: Option<Arc<Resolver>>,
    /// Its hot set.
    pub hot: Arc<HotSet>,
}

/// A query node.
pub struct QueryNode {
    /// Name, as in the shard map.
    pub name: String,
    tenants: RwLock<HashMap<String, Arc<NodeTenant>>>,
    generations: Mutex<HashMap<String, Arc<GenerationRecord>>>,
    /// Counters.
    pub stats: NodeStats,
}

impl std::fmt::Debug for QueryNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("QueryNode").field("name", &self.name).finish()
    }
}

/// The read scope of a caller under a tenant's permissions. Without a caller, only nodes without
/// permissions configured serve (fail closed).
pub fn scope_of(resolver: Option<&Resolver>, caller: Option<&Identity>) -> ReadScope {
    match (resolver, caller) {
        (None, _) => ReadScope::All,
        (Some(r), Some(id)) => r.decide(id).scope,
        (Some(_), None) => ReadScope::none(),
    }
}

/// Whether an import specifier names a package of an ecosystem.
pub fn imports_package(ecosystem: &str, package: &str, specifier: &str) -> bool {
    let under = |root: &str, sep: &str| specifier == root || specifier.starts_with(&format!("{root}{sep}"));
    match ecosystem {
        "npm" => under(package, "/"),
        "gomod" => under(package, "/"),
        "cargo" => under(&package.replace('-', "_"), "::"),
        "pypi" => {
            let m = package.replace('-', "_").to_ascii_lowercase();
            let s = specifier.trim_start_matches('.').to_ascii_lowercase();
            s == m || s.starts_with(&format!("{m}."))
        }
        _ => specifier == package,
    }
}

impl QueryNode {
    /// A node with no tenants.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.into(),
            tenants: RwLock::new(HashMap::new()),
            generations: Mutex::new(HashMap::new()),
            stats: NodeStats::default(),
        }
    }

    /// Serves a tenant.
    pub fn add_tenant(&self, tenant: &str, t: NodeTenant) {
        self.tenants
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(tenant.into(), Arc::new(t));
    }

    /// A tenant's view.
    pub fn tenant(&self, tenant: &str) -> Option<Arc<NodeTenant>> {
        self.tenants
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(tenant)
            .cloned()
    }

    fn generation(&self, t: &NodeTenant, id: &str) -> Result<Arc<GenerationRecord>, NodeError> {
        if let Some(g) = self.generations.lock().unwrap_or_else(|e| e.into_inner()).get(id) {
            return Ok(g.clone());
        }
        let g = Arc::new(
            t.catalog
                .generation(id)
                .map_err(|e| NodeError::Failed(e.to_string()))?
                .ok_or(NodeError::NotFound)?,
        );
        let mut m = self.generations.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 50_000 {
            m.clear();
        }
        m.insert(id.to_string(), g.clone());
        Ok(g)
    }

    fn admit(&self, t: &NodeTenant, caller: Option<&Identity>, repo: &str) -> Result<(), NodeError> {
        if scope_of(t.resolver.as_deref(), caller).allows(repo) {
            Ok(())
        } else {
            self.stats.denied.fetch_add(1, Ordering::Relaxed);
            cerag_telemetry::recorder::count("authz.denied", &[("where", "node")], 1);
            Err(NodeError::NotFound)
        }
    }

    fn search(&self, r: &SearchRequest, timeout: Duration) -> Result<NodeResponse, NodeError> {
        let started = Instant::now();
        let t = self.tenant(&r.tenant).ok_or(NodeError::NotFound)?;
        let scope = scope_of(t.resolver.as_deref(), r.caller.as_ref());
        let k = r.k.clamp(1, 200);
        let limits = cerag_lexical::search::Limits {
            max_results: if r.under.is_some() { k * 8 } else { k },
            timeout,
            ..Default::default()
        };
        let filters = cerag_lexical::search::Filters::default();
        // The symbol query's automata are built once for the whole batch.
        let prepared = (r.mode == QueryMode::Symbol).then(|| cerag_lexical::SymbolQuery::new(&r.query));
        // One search per generation: its shards together, so scores use the repository's statistics.
        let mut groups: Vec<(&str, Vec<&Unit>)> = Vec::new();
        for u in &r.units {
            match groups.iter_mut().find(|(g, _)| *g == u.generation) {
                Some((_, v)) => v.push(u),
                None => groups.push((&u.generation, vec![u])),
            }
        }
        let (mut hits, mut skipped, mut tier, mut searched) = (Vec::new(), Vec::new(), Tier::Memory, 0);
        for (gen_id, us) in groups {
            if started.elapsed() >= timeout {
                skipped.extend(us.iter().map(|u| u.label()));
                continue;
            }
            // Access, then the units must be what they claim: shards of that repository's generation.
            let repo = &us[0].repo;
            if !scope.allows(repo) {
                self.stats.denied.fetch_add(1, Ordering::Relaxed);
                cerag_telemetry::recorder::count("authz.denied", &[("where", "node")], 1);
                continue;
            }
            let g = match self.generation(&t, gen_id) {
                Ok(g) => g,
                Err(NodeError::NotFound) => continue,
                Err(e) => return Err(e),
            };
            let keys = g.indexes.get("lexical");
            let mut shards = Vec::with_capacity(us.len());
            for u in &us {
                if g.repo != u.repo || !keys.is_some_and(|v| v.contains(&u.key)) {
                    continue;
                }
                let key = SegmentKey::from_hex(&u.key).ok_or(NodeError::NotFound)?;
                let (shard, level) = t
                    .cold
                    .shard(&u.repo, &key)
                    .map_err(|e| NodeError::Failed(e.to_string()))?
                    .ok_or_else(|| NodeError::Failed(format!("shard {} is missing", u.label())))?;
                tier = tier.max(level);
                shards.push(shard);
            }
            if shards.is_empty() {
                continue;
            }
            searched += 1;
            let res = match &prepared {
                None => cerag_lexical::search::ranked(&shards, &r.query, &filters, &limits),
                Some(p) => cerag_lexical::symbols_with(p, &shards, &filters, &limits),
            };
            let before = hits.len();
            hits.extend(
                res.hits
                    .into_iter()
                    .filter(|h| {
                        r.under
                            .as_deref()
                            .is_none_or(|u| u.is_empty() || h.path.starts_with(u))
                    })
                    .take(k)
                    .map(|h| FleetHit {
                        repo: g.repo.clone(),
                        commit: g.commit.clone(),
                        path: h.path,
                        start_line: h.start_line,
                        end_line: h.end_line,
                        score: h.score,
                        symbol: h.symbol.map(|s| s.qualified),
                    }),
            );
            if hits.len() > before {
                t.hot.touch(Kind::Repo, &g.repo);
            }
        }
        // Nothing the caller may read: the same answer as nothing at all.
        if searched == 0 && skipped.is_empty() {
            return Err(NodeError::NotFound);
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score));
        hits.truncate(k);
        Ok(NodeResponse::Hits { hits, tier, skipped })
    }

    fn usages(&self, r: &UsagesRequest) -> Result<(NodeResponse, Tier), NodeError> {
        let t = self.tenant(&r.tenant).ok_or(NodeError::NotFound)?;
        self.admit(&t, r.caller.as_ref(), &r.repo)?;
        let g = self.generation(&t, &r.generation)?;
        if g.repo != r.repo {
            return Err(NodeError::NotFound);
        }
        let Some((table, tier)) = t
            .cold
            .graph(&r.repo, &g)
            .map_err(|e| NodeError::Failed(e.to_string()))?
        else {
            return Ok((NodeResponse::Usages { usages: Vec::new() }, Tier::Memory));
        };
        let package = normalise_name(&r.ecosystem, &r.package);
        let pg = &table.projects;
        let mut usages = Vec::new();
        let mut version = None;
        for d in &pg.dependencies {
            let family = pg.projects.get(d.project as usize).map(|p| p.family);
            if family.and_then(cerag_catalog::packages::ecosystem_of) != Some(r.ecosystem.as_str())
                || normalise_name(&r.ecosystem, &d.name) != package
            {
                continue;
            }
            if d.direct && version.is_none() {
                version = d
                    .version
                    .clone()
                    .or_else(|| Some(d.requirement.clone()).filter(|s| !s.is_empty()));
            }
            usages.push(Usage {
                repo: g.repo.clone(),
                commit: g.commit.clone(),
                kind: UsageKind::Dependency,
                path: d.manifest.clone(),
                line: d.line,
                detail: d.requirement.clone(),
                version: d.version.clone(),
            });
        }
        let mut imports: Vec<Usage> = table
            .externals
            .iter()
            .filter(|e| imports_package(&r.ecosystem, &r.package, &e.specifier))
            .map(|e| Usage {
                repo: g.repo.clone(),
                commit: g.commit.clone(),
                kind: UsageKind::Import,
                path: table.files.get(e.file as usize).cloned().unwrap_or_default(),
                line: e.line,
                detail: e.specifier.clone(),
                version: version.clone(),
            })
            .collect();
        // With a symbol: only importing files that also use that identifier.
        if let Some(sym) = r.symbol.as_deref().filter(|s| !s.is_empty()) {
            let mut mentions = std::collections::HashSet::new();
            for k in g.indexes.get("lexical").into_iter().flatten() {
                let Some(key) = SegmentKey::from_hex(k) else {
                    continue;
                };
                let Some((shard, _)) = t
                    .cold
                    .shard(&r.repo, &key)
                    .map_err(|e| NodeError::Failed(e.to_string()))?
                else {
                    continue;
                };
                // The identifier itself, whole (code tokens are indexed whole and lower-cased).
                for (doc, _) in shard.term_postings(&sym.to_lowercase()) {
                    if let Some(d) = shard.docs.get(doc as usize) {
                        mentions.insert(d.path.clone());
                    }
                }
            }
            imports.retain(|u| mentions.contains(&u.path));
        }
        usages.extend(imports);
        Ok((NodeResponse::Usages { usages }, tier))
    }

    fn prewarm(
        &self,
        tenant: &str,
        repo: &str,
        ref_name: &str,
        memory: bool,
    ) -> Result<NodeResponse, NodeError> {
        let t = self.tenant(tenant).ok_or(NodeError::NotFound)?;
        let Some(state) = t
            .catalog
            .resolve(repo, ref_name)
            .map_err(|e| NodeError::Failed(e.to_string()))?
        else {
            return Err(NodeError::NotFound);
        };
        let g = self.generation(&t, &state.generation)?;
        t.hot.touch_at(Kind::Repo, repo, Instant::now(), 5.0);
        t.cold
            .set_hot(repo, true)
            .map_err(|e| NodeError::Failed(e.to_string()))?;
        let p = t
            .cold
            .prewarm(&g, memory)
            .map_err(|e| NodeError::Failed(e.to_string()))?;
        Ok(NodeResponse::Prewarmed(p))
    }
}

impl ShardService for QueryNode {
    fn call(&self, req: &NodeRequest, timeout: Duration) -> Result<NodeResponse, NodeError> {
        let started = Instant::now();
        let out = match req {
            NodeRequest::Search(r) => self.search(r, timeout).map(|resp| {
                let tier = match &resp {
                    NodeResponse::Hits { tier, .. } => *tier,
                    _ => Tier::Memory,
                };
                (resp, tier)
            }),
            NodeRequest::Usages(r) => self.usages(r),
            NodeRequest::Prewarm {
                tenant,
                repo,
                ref_name,
                memory,
            } => return self.prewarm(tenant, repo, ref_name, *memory),
        };
        self.stats.calls.fetch_add(1, Ordering::Relaxed);
        let op = match req {
            NodeRequest::Search(_) => "search",
            NodeRequest::Usages(_) => "usages",
            NodeRequest::Prewarm { .. } => "prewarm",
        };
        cerag_telemetry::recorder::count("fleet.calls", &[("op", op)], 1);
        let (resp, tier) = out?;
        if tier == Tier::Origin {
            self.stats.cold.record(started.elapsed());
        } else {
            self.stats.warm.record(started.elapsed());
        }
        // Cold and warm objectives (NFR-093): node calls by the slowest level they read.
        let level = match tier {
            Tier::Memory => "memory",
            Tier::Disk => "disk",
            Tier::Origin => "origin",
        };
        cerag_telemetry::recorder::observe(
            "fleet.call_ms",
            &[("tier", level)],
            started.elapsed().as_secs_f64() * 1000.0,
        );
        Ok(resp)
    }
}

// --- HTTP between nodes ----------------------------------------------------------------------------

/// The path nodes serve calls on.
pub const CALL_PATH: &str = "/fleet/v1/call";

/// Requests older or newer than this are refused (replays).
const MAX_SKEW_SECS: i64 = 60;

type HmacSha256 = hmac::Hmac<sha2::Sha256>;

fn mac(key: &[u8], time: i64, body: &[u8]) -> HmacSha256 {
    use hmac::Mac;
    let mut m = HmacSha256::new_from_slice(key).expect("HMAC takes any key length");
    m.update(time.to_string().as_bytes());
    m.update(b"\n");
    m.update(body);
    m
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// A node reached over HTTP.
pub struct HttpNode {
    url: String,
    key: Vec<u8>,
    http: reqwest::blocking::Client,
}

impl std::fmt::Debug for HttpNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpNode").field("url", &self.url).finish()
    }
}

impl HttpNode {
    /// A client for the node at `base` (`https://node-3:7443`; plain HTTP only to loopback).
    pub fn new(base: &str, key: &[u8], ca_file: Option<&std::path::Path>) -> Result<Self, String> {
        let host = base
            .split_once("://")
            .map(|(_, r)| r.split(['/', ':']).next().unwrap_or(""))
            .unwrap_or("");
        if base.starts_with("http://") && !crate::tls::is_loopback(host) {
            return Err(format!("refusing plain HTTP to node {host}: use https://"));
        }
        if key.len() < 32 {
            return Err("the node key must be at least 32 bytes".into());
        }
        let tls = crate::tls::client_config(ca_file).map_err(|e| e.to_string())?;
        let http = reqwest::blocking::Client::builder()
            .tls_backend_preconfigured(tls)
            .pool_max_idle_per_host(64)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            url: format!("{}{CALL_PATH}", base.trim_end_matches('/')),
            key: key.to_vec(),
            http,
        })
    }
}

impl ShardService for HttpNode {
    fn call(&self, req: &NodeRequest, timeout: Duration) -> Result<NodeResponse, NodeError> {
        use hmac::Mac;
        let body = serde_json::to_vec(req).map_err(|e| NodeError::Failed(e.to_string()))?;
        let time = unix_now();
        let sig = hex(&mac(&self.key, time, &body).finalize().into_bytes());
        let resp = self
            .http
            .post(&self.url)
            .timeout(timeout)
            .header("content-type", "application/json")
            .header("x-cerag-time", time.to_string())
            .header("x-cerag-mac", sig)
            .body(body)
            .send()
            .map_err(|e| {
                if e.is_timeout() {
                    NodeError::Timeout
                } else {
                    NodeError::Failed(e.to_string())
                }
            })?;
        let status = resp.status();
        let bytes = resp.bytes().map_err(|e| {
            if e.is_timeout() {
                NodeError::Timeout
            } else {
                NodeError::Failed(e.to_string())
            }
        })?;
        if status.is_success() {
            serde_json::from_slice(&bytes).map_err(|e| NodeError::Failed(e.to_string()))
        } else {
            Err(serde_json::from_slice(&bytes).unwrap_or(NodeError::Failed(format!("HTTP {status}"))))
        }
    }
}

/// The HTTP application of a node.
pub fn router(node: Arc<QueryNode>, key: Vec<u8>) -> axum::Router {
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::IntoResponse;
    let state = Arc::new((node, key));
    async fn call(
        State(s): State<Arc<(Arc<QueryNode>, Vec<u8>)>>,
        headers: HeaderMap,
        body: Bytes,
    ) -> axum::response::Response {
        use hmac::Mac;
        let get = |h: &str| headers.get(h).and_then(|v| v.to_str().ok()).map(String::from);
        let (Some(time), Some(sig)) = (get("x-cerag-time"), get("x-cerag-mac")) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        let Ok(time) = time.parse::<i64>() else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        if (unix_now() - time).abs() > MAX_SKEW_SECS {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let Some(sig) = unhex(&sig) else {
            return StatusCode::UNAUTHORIZED.into_response();
        };
        if mac(&s.1, time, &body).verify_slice(&sig).is_err() {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let Ok(req) = serde_json::from_slice::<NodeRequest>(&body) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let node = s.0.clone();
        let r = tokio::task::spawn_blocking(move || node.call(&req, Duration::from_secs(30))).await;
        match r {
            Ok(Ok(resp)) => (StatusCode::OK, axum::Json(resp)).into_response(),
            Ok(Err(e)) => {
                let code = match e {
                    NodeError::NotFound => StatusCode::NOT_FOUND,
                    NodeError::Timeout => StatusCode::GATEWAY_TIMEOUT,
                    NodeError::Overloaded => StatusCode::SERVICE_UNAVAILABLE,
                    NodeError::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
                };
                (code, axum::Json(e)).into_response()
            }
            Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
        }
    }
    axum::Router::new()
        .route(CALL_PATH, axum::routing::post(call))
        .route("/healthz", axum::routing::get(|| async { "ok" }))
        .layer(axum::extract::DefaultBodyLimit::max(1 << 20))
        .with_state(state)
}

/// Serves a node on `listener` until `shutdown` resolves.
pub async fn serve(
    node: Arc<QueryNode>,
    key: Vec<u8>,
    listener: tokio::net::TcpListener,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router(node, key))
        .with_graceful_shutdown(shutdown)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_match_per_ecosystem() {
        assert!(imports_package("npm", "@acme/ui", "@acme/ui/button"));
        assert!(!imports_package("npm", "@acme/ui", "@acme/uikit"));
        assert!(imports_package("cargo", "acme-core", "acme_core::pricing::total"));
        assert!(imports_package("pypi", "Acme-Core", "acme_core.pricing"));
        assert!(imports_package(
            "gomod",
            "github.com/acme/core",
            "github.com/acme/core/pricing"
        ));
        assert!(!imports_package(
            "gomod",
            "github.com/acme/core",
            "github.com/acme/corex"
        ));
    }

    #[test]
    fn latency_quantiles() {
        let l = Latencies::default();
        for ms in 1..=100 {
            l.record(Duration::from_millis(ms));
        }
        let p95 = l.quantile(0.95).unwrap();
        assert!(
            p95 >= Duration::from_millis(95) && p95 < Duration::from_millis(150),
            "{p95:?}"
        );
        assert!(l.quantile(0.5).unwrap() < p95);
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(unhex(&hex(&[0, 255, 16])).unwrap(), vec![0, 255, 16]);
        assert!(unhex("abc").is_none());
    }
}
