//! Federated queries (BP-26: INC-041 to INC-045, GRA-074).
//!
//! A query over a set of repositories:
//! 1. **Scope.** The declared repositories, or, when the caller asks for it explicitly, every
//!    repository it may read (CON-013, INC-045). Either way intersected with the caller's read scope;
//!    a named repository the caller may not read is dropped exactly as one that does not exist.
//! 2. **Units.** The default-branch generation of each, and its lexical shards ([`super::shard`]).
//! 3. **Fan-out.** Each unit goes to its primary node, then a replica if the primary fails. Calls run
//!    in parallel and share one deadline. Every node checks the caller's access again.
//! 4. **Merge.** A global top k by score. When the deadline passes first, the result is returned
//!    with what arrived and flagged partial, naming the shards that did not answer.
//!
//! **Reverse lookup (INC-044)** asks the same repositories' link tables what declares or imports a
//! package, optionally narrowed to files that mention a symbol. **Cross-repository resolution
//! (INC-041, INC-042, GRA-074)** follows a consumer's dependency to the producing repository through
//! the package catalogue, at the generation of the consumer's version or the nearest indexed one.

use super::node::{
    FleetHit, NodeError, NodeRequest, NodeResponse, QueryMode, SearchRequest, ShardService, Usage, UsageKind,
    UsagesRequest, scope_of,
};
use super::quota::{Quotas, Refused};
use super::shard::{ShardMap, Unit, heads, units};
use cerag_authz::{Identity, ReadScope, Resolver};
use cerag_catalog::CatalogStore;
use cerag_catalog::packages::{self, Skew};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Which repositories a query covers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FleetScope {
    /// These repositories.
    Repos(Vec<String>),
    /// Every repository the caller may read: an explicit widening (CON-013).
    Readable,
}

/// A federated search.
#[derive(Debug, Clone)]
pub struct FleetQuery {
    /// The caller.
    pub caller: Option<Identity>,
    /// Scope.
    pub scope: FleetScope,
    /// Query.
    pub query: String,
    /// Mode.
    pub mode: QueryMode,
    /// Results.
    pub k: usize,
    /// Deadline; the federation's default when `None`.
    pub deadline: Option<Duration>,
}

/// A federated result.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct FleetResult {
    /// Hits, best first; each names its repository and commit.
    pub hits: Vec<FleetHit>,
    /// Some shards did not answer in time or failed.
    pub partial: bool,
    /// Shards that did not answer before the deadline (`repo#index/of`).
    pub timed_out: Vec<String>,
    /// Shards whose every owner failed, with why.
    pub failed: Vec<(String, String)>,
    /// Repositories searched.
    pub repos: usize,
    /// Shards asked.
    pub shards: usize,
    /// Time taken, milliseconds.
    pub ms: u64,
    /// The trace its explanation record is kept under (NFR-043).
    pub trace_id: Option<String>,
    /// Cold units left out by path tiering (BP-55): their paths were not in the query's scope. Pass
    /// `under` to search them.
    #[serde(default)]
    pub cold: usize,
}

/// A federated reverse lookup.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageResult {
    /// The package's producer, when the catalogue knows it and the caller may read it.
    pub producer: Option<packages::Resolution>,
    /// Uses in consumer repositories (never the producer's own).
    pub usages: Vec<Usage>,
    /// Repositories using it.
    pub repos: Vec<String>,
    /// Consumers on another version than the producer's newest indexed one: (repository, version).
    pub skewed: Vec<(String, String)>,
    /// Repositories that did not answer.
    pub partial: bool,
    /// Which.
    pub timed_out: Vec<String>,
}

/// Where a cross-repository reference leads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrossRef {
    /// The producing package and the generation read.
    pub package: packages::PackageRecord,
    /// The generation searched.
    pub generation: String,
    /// The consumer's version, when it differs from the one used (INC-042).
    pub skew: Option<Skew>,
    /// The symbol's definitions in the producer, each naming repository and commit.
    pub definitions: Vec<FleetHit>,
    /// The package-scoped symbol identity (GRA-004): `<manager> <name> <version> <descriptor>`.
    pub symbol: String,
    /// Whether the search was cut short.
    pub partial: bool,
}

/// Why a federated call was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FleetError {
    /// A quota (INC-083).
    Quota(Refused),
    /// The catalogue failed.
    Catalog(String),
}

impl std::fmt::Display for FleetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FleetError::Quota(r) => write!(f, "{r}"),
            FleetError::Catalog(e) => write!(f, "catalogue: {e}"),
        }
    }
}

impl std::error::Error for FleetError {}

fn ce(e: impl std::fmt::Display) -> FleetError {
    FleetError::Catalog(e.to_string())
}

/// The front of the fleet for one tenant: plans and fans out queries.
pub struct Federation {
    /// Tenant.
    pub tenant: String,
    /// Its catalogue.
    pub catalog: Arc<dyn CatalogStore>,
    /// Placement.
    pub map: ShardMap,
    /// Nodes by name.
    pub nodes: HashMap<String, Arc<dyn ShardService>>,
    /// Permissions; `None` serves everything (local mode, tests).
    pub resolver: Option<Arc<Resolver>>,
    /// Quotas.
    pub quotas: Option<Arc<Quotas>>,
    /// Default deadline.
    pub deadline: Duration,
    /// Parallel calls per query.
    pub parallel: usize,
    /// Path tiering for class XL repositories (BP-55); every unit is searched without it.
    pub tiering: Option<Arc<super::tier::Tiering>>,
}

impl std::fmt::Debug for Federation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Federation")
            .field("tenant", &self.tenant)
            .field("nodes", &self.map.nodes())
            .finish()
    }
}

/// What to search the units for.
struct UnitQuery<'a> {
    query: &'a str,
    mode: QueryMode,
    k: usize,
    under: Option<String>,
    deadline: Duration,
}

/// One job of a fan-out: the units (or repositories) it covers, the request, and the nodes to try in
/// order.
struct Job {
    labels: Vec<String>,
    owners: Vec<String>,
    req: NodeRequest,
}

/// Results of a fan-out: the answers, and what was missing.
struct Gathered {
    answers: Vec<NodeResponse>,
    timed_out: Vec<String>,
    failed: Vec<(String, String)>,
}

impl Federation {
    /// A federation over `nodes` placed by `map`.
    pub fn new(
        tenant: &str,
        catalog: Arc<dyn CatalogStore>,
        map: ShardMap,
        nodes: HashMap<String, Arc<dyn ShardService>>,
    ) -> Self {
        Self {
            tenant: tenant.into(),
            catalog,
            map,
            nodes,
            resolver: None,
            quotas: None,
            deadline: Duration::from_secs(2),
            parallel: 32,
            tiering: None,
        }
    }

    /// The caller's read scope.
    pub fn read_scope(&self, caller: Option<&Identity>) -> ReadScope {
        scope_of(self.resolver.as_deref(), caller)
    }

    /// The repositories a scope covers for a caller (CON-013, INC-045).
    pub fn repos(&self, caller: Option<&Identity>, scope: &FleetScope) -> Result<Vec<String>, FleetError> {
        let readable = self.read_scope(caller);
        let named = match scope {
            FleetScope::Repos(r) => r.clone(),
            FleetScope::Readable => self.catalog.repos().map_err(ce)?,
        };
        let mut out: Vec<String> = named.into_iter().filter(|r| readable.allows(r)).collect();
        out.sort();
        out.dedup();
        Ok(out)
    }

    fn check_quota(&self, caller: Option<&Identity>) -> Result<(), FleetError> {
        if let Some(q) = &self.quotas {
            let user = caller.map(|c| c.key()).unwrap_or_default();
            q.query(&self.tenant, &user).map_err(|r| {
                cerag_telemetry::recorder::count("quota.refused", &[("quota", r.what)], 1);
                FleetError::Quota(r)
            })?;
        }
        Ok(())
    }

    /// Runs jobs in parallel until done or `deadline`, trying each job's owners in order.
    fn gather(&self, jobs: Vec<Job>, deadline: Duration) -> Gathered {
        let started = Instant::now();
        let n = jobs.len();
        let labels: Vec<Vec<String>> = jobs.iter().map(|j| j.labels.clone()).collect();
        let queue = Arc::new(Mutex::new(
            jobs.into_iter().enumerate().collect::<VecDeque<(usize, Job)>>(),
        ));
        let (tx, rx) = mpsc::channel::<(usize, Result<NodeResponse, NodeError>)>();
        let workers = self.parallel.clamp(1, 256).min(n);
        for _ in 0..workers {
            let (queue, tx) = (queue.clone(), tx.clone());
            let nodes = self.nodes.clone();
            std::thread::spawn(move || {
                loop {
                    let Some((id, job)) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop_front() else {
                        break;
                    };
                    let mut last = NodeError::Failed("no node owns this shard".into());
                    let mut answer = None;
                    for owner in &job.owners {
                        let left = deadline.saturating_sub(started.elapsed());
                        if left.is_zero() {
                            last = NodeError::Timeout;
                            break;
                        }
                        let Some(node) = nodes.get(owner) else { continue };
                        match node.call(&job.req, left) {
                            Ok(r) => {
                                answer = Some(Ok(r));
                                break;
                            }
                            // Not found is an answer (the caller may not read it), not a failure.
                            Err(NodeError::NotFound) => {
                                answer = Some(Err(NodeError::NotFound));
                                break;
                            }
                            Err(e) => last = e,
                        }
                    }
                    if tx.send((id, answer.unwrap_or(Err(last)))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(tx);
        let mut done: HashMap<usize, Result<NodeResponse, NodeError>> = HashMap::new();
        while done.len() < n {
            let left = deadline.saturating_sub(started.elapsed());
            match rx.recv_timeout(left) {
                Ok((id, r)) => {
                    done.insert(id, r);
                }
                Err(_) => break,
            }
        }
        // Whatever is left in the queue is never started.
        queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut g = Gathered {
            answers: Vec::new(),
            timed_out: Vec::new(),
            failed: Vec::new(),
        };
        for (id, ls) in labels.into_iter().enumerate() {
            match done.remove(&id) {
                Some(Ok(r)) => {
                    if let NodeResponse::Hits { skipped, .. } = &r {
                        g.timed_out.extend(skipped.iter().cloned());
                    }
                    g.answers.push(r);
                }
                Some(Err(NodeError::NotFound)) => {}
                Some(Err(NodeError::Timeout)) | None => g.timed_out.extend(ls),
                Some(Err(e)) => g.failed.extend(ls.into_iter().map(|l| (l, e.to_string()))),
            }
        }
        g.timed_out.sort();
        g.failed.sort();
        g
    }

    fn owners(&self, key: &str) -> Vec<String> {
        self.map.owners_of(key).into_iter().map(String::from).collect()
    }

    fn search_units(&self, caller: Option<&Identity>, units: Vec<Unit>, q: UnitQuery<'_>) -> FleetResult {
        let UnitQuery {
            query,
            mode,
            k,
            under,
            deadline,
        } = q;
        let started = Instant::now();
        let repos: std::collections::BTreeSet<&str> = units.iter().map(|u| u.repo.as_str()).collect();
        let repos = repos.len();
        let shards = units.len();
        // One call per set of owners: a node searches all its units for the query at once.
        let mut batches: BTreeMap<Vec<String>, Vec<Unit>> = BTreeMap::new();
        for u in units {
            batches
                .entry(self.owners(&self.map.placement_key(&u)))
                .or_default()
                .push(u);
        }
        let jobs: Vec<Job> = batches
            .into_iter()
            .map(|(owners, units)| Job {
                labels: units.iter().map(Unit::label).collect(),
                owners,
                req: NodeRequest::Search(SearchRequest {
                    tenant: self.tenant.clone(),
                    caller: caller.cloned(),
                    units,
                    query: query.to_string(),
                    mode,
                    k,
                    under: under.clone(),
                }),
            })
            .collect();
        let g = self.gather(jobs, deadline);
        let mut hits: Vec<FleetHit> = g
            .answers
            .into_iter()
            .flat_map(|r| match r {
                NodeResponse::Hits { hits, .. } => hits,
                _ => Vec::new(),
            })
            .collect();
        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| (&a.repo, &a.path, a.start_line).cmp(&(&b.repo, &b.path, b.start_line)))
        });
        hits.dedup_by(|a, b| a.repo == b.repo && a.path == b.path && a.start_line == b.start_line);
        hits.truncate(k);
        FleetResult {
            hits,
            partial: !g.timed_out.is_empty() || !g.failed.is_empty(),
            timed_out: g.timed_out,
            failed: g.failed,
            repos,
            shards,
            ms: started.elapsed().as_millis() as u64,
            trace_id: None,
            cold: 0,
        }
    }

    /// A federated search (INC-043).
    pub fn search(&self, q: &FleetQuery) -> Result<FleetResult, FleetError> {
        self.search_under(q, None)
    }

    /// A federated search over paths under `under` only (a directory prefix). With path tiering, this
    /// is how cold paths are searched: their units are loaded on demand (BP-55).
    pub fn search_under(&self, q: &FleetQuery, under: Option<&str>) -> Result<FleetResult, FleetError> {
        self.check_quota(q.caller.as_ref())?;
        let repos = self.repos(q.caller.as_ref(), &q.scope)?;
        let gens = heads(self.catalog.as_ref(), &repos).map_err(ce)?;
        let mut units: Vec<Unit> = Vec::new();
        let mut cold = 0;
        for g in &gens {
            let all = super::shard::units(g);
            match &self.tiering {
                Some(t) => {
                    let plan = t.plan(g, all, under);
                    cold += plan.cold.len();
                    units.extend(plan.searched);
                }
                None => units.extend(all),
            }
        }
        let mut r = self.search_units(
            q.caller.as_ref(),
            units,
            UnitQuery {
                query: &q.query,
                mode: q.mode,
                k: q.k,
                under: under.map(String::from),
                deadline: q.deadline.unwrap_or(self.deadline),
            },
        );
        r.cold = cold;
        // What queries return is what is hot.
        if let Some(t) = &self.tiering {
            for h in r.hits.iter().take(10) {
                t.touch(&h.repo, &h.path);
            }
        }
        if r.partial {
            cerag_telemetry::recorder::count("fleet.partial", &[], 1);
        }
        // The plan and outcome, kept for the configured period (NFR-043).
        let trace_id = cerag_telemetry::current_trace_id().unwrap_or_else(|| {
            blake3::hash(format!("{:?}{}", Instant::now(), q.query).as_bytes()).to_hex()[..32].to_string()
        });
        cerag_telemetry::explain::keep(&serde_json::json!({
            "trace_id": trace_id, "kind": "federation", "tenant": self.tenant,
            "query": q.query, "mode": q.mode, "scope": match &q.scope {
                FleetScope::Repos(r) => serde_json::json!({"repos": r}),
                FleetScope::Readable => serde_json::json!("readable"),
            },
            "repos": r.repos, "shards": r.shards, "partial": r.partial, "timed_out": r.timed_out,
            "failed": r.failed, "ms": r.ms,
            "top": r.hits.iter().take(20).map(|h| serde_json::json!({"repo": h.repo, "path": h.path,
                "line": h.start_line, "score": h.score})).collect::<Vec<_>>(),
        }));
        r.trace_id = Some(trace_id);
        Ok(r)
    }

    /// Who uses a package (INC-044): over the default-branch generations of the scope's readable
    /// repositories, excluding the producer itself.
    pub fn usages(
        &self,
        caller: Option<&Identity>,
        scope: &FleetScope,
        ecosystem: &str,
        package: &str,
        symbol: Option<&str>,
    ) -> Result<UsageResult, FleetError> {
        self.check_quota(caller)?;
        let readable = self.read_scope(caller);
        let producer = packages::resolve(self.catalog.as_ref(), ecosystem, package, None, &|r| {
            readable.allows(r)
        })
        .map_err(ce)?;
        let repos = self.repos(caller, scope)?;
        let gens = heads(self.catalog.as_ref(), &repos).map_err(ce)?;
        let jobs: Vec<Job> = gens
            .iter()
            .filter(|g| producer.as_ref().is_none_or(|p| p.package.repo != g.repo))
            .map(|g| Job {
                labels: vec![g.repo.clone()],
                owners: self.owners(&g.repo),
                req: NodeRequest::Usages(UsagesRequest {
                    tenant: self.tenant.clone(),
                    caller: caller.cloned(),
                    repo: g.repo.clone(),
                    generation: g.id.clone(),
                    ecosystem: ecosystem.into(),
                    package: package.into(),
                    symbol: symbol.map(String::from),
                }),
            })
            .collect();
        let g = self.gather(jobs, self.deadline);
        let mut usages: Vec<Usage> = g
            .answers
            .into_iter()
            .flat_map(|r| match r {
                NodeResponse::Usages { usages } => usages,
                _ => Vec::new(),
            })
            .collect();
        usages.sort_by(|a, b| (&a.repo, a.kind, &a.path, a.line).cmp(&(&b.repo, b.kind, &b.path, b.line)));
        let mut repos: Vec<String> = usages.iter().map(|u| u.repo.clone()).collect();
        repos.dedup();
        let mut skewed = Vec::new();
        if let Some(p) = &producer {
            let newest = packages::Version::parse(&p.package.version);
            let mut seen = BTreeMap::new();
            for u in usages.iter().filter(|u| u.kind == UsageKind::Dependency) {
                let declared = u
                    .version
                    .clone()
                    .or_else(|| Some(u.detail.clone()).filter(|d| !d.is_empty()));
                if let Some(v) = &declared
                    && packages::Version::parse(v) != newest
                {
                    seen.entry(u.repo.clone()).or_insert_with(|| v.clone());
                }
            }
            skewed = seen.into_iter().collect();
        }
        let mut timed_out = g.timed_out;
        timed_out.extend(g.failed.into_iter().map(|(l, _)| l));
        Ok(UsageResult {
            producer,
            usages,
            repos,
            skewed,
            partial: !timed_out.is_empty(),
            timed_out,
        })
    }

    /// Resolves a reference from `consumer` to `symbol` of an external package (INC-041, INC-042,
    /// GRA-074): the consumer's declared version, the producing repository's generation for it (or the
    /// nearest indexed version, flagged), and the symbol's definitions there. `None` when the package is
    /// not in the catalogue or its producer is not readable.
    pub fn resolve_reference(
        &self,
        caller: Option<&Identity>,
        consumer: &str,
        ecosystem: &str,
        package: &str,
        symbol: &str,
    ) -> Result<Option<CrossRef>, FleetError> {
        self.check_quota(caller)?;
        let readable = self.read_scope(caller);
        if !readable.allows(consumer) {
            return Ok(None);
        }
        // The consumer's version, from its own dependency declarations.
        let wanted = {
            let gens = heads(self.catalog.as_ref(), &[consumer.to_string()]).map_err(ce)?;
            let mut v = None;
            if let Some(g) = gens.first() {
                let jobs = vec![Job {
                    labels: vec![consumer.into()],
                    owners: self.owners(consumer),
                    req: NodeRequest::Usages(UsagesRequest {
                        tenant: self.tenant.clone(),
                        caller: caller.cloned(),
                        repo: consumer.into(),
                        generation: g.id.clone(),
                        ecosystem: ecosystem.into(),
                        package: package.into(),
                        symbol: None,
                    }),
                }];
                for r in self.gather(jobs, self.deadline).answers {
                    if let NodeResponse::Usages { usages } = r {
                        v = usages
                            .iter()
                            .filter(|u| u.kind == UsageKind::Dependency)
                            .find_map(|u| {
                                u.version
                                    .clone()
                                    .or_else(|| Some(u.detail.clone()).filter(|d| !d.is_empty()))
                            });
                    }
                }
            }
            v
        };
        let Some(res) = packages::resolve(
            self.catalog.as_ref(),
            ecosystem,
            package,
            wanted.as_deref(),
            &|r| readable.allows(r),
        )
        .map_err(ce)?
        else {
            return Ok(None);
        };
        let Some(gen_rec) = self.catalog.generation(&res.generation).map_err(ce)? else {
            return Ok(None);
        };
        let root = if res.package.root.is_empty() {
            None
        } else {
            Some(format!("{}/", res.package.root.trim_end_matches('/')))
        };
        let found = self.search_units(
            caller,
            units(&gen_rec),
            UnitQuery {
                query: symbol,
                mode: QueryMode::Symbol,
                k: 10,
                under: root,
                deadline: self.deadline,
            },
        );
        let manager = match ecosystem {
            "gomod" => "go",
            e => e,
        };
        // The descriptor: the definition's path within its package, then its qualified name.
        let descriptor = found
            .hits
            .first()
            .map(|h| {
                let rel = h
                    .path
                    .strip_prefix(&format!("{}/", res.package.root.trim_end_matches('/')))
                    .unwrap_or(&h.path);
                format!("{rel}/{}", h.symbol.as_deref().unwrap_or(symbol))
            })
            .unwrap_or_else(|| symbol.to_string());
        Ok(Some(CrossRef {
            symbol: format!(
                "{manager} {} {} {}",
                res.package.name, res.package.version, descriptor
            ),
            package: res.package,
            generation: res.generation,
            skew: res.skew,
            definitions: found.hits,
            partial: found.partial,
        }))
    }

    /// Pre-warms a ref's generation on its primary node (INC-080).
    pub fn prewarm(&self, repo: &str, ref_name: &str, memory: bool) -> Result<NodeResponse, NodeError> {
        let mut last = NodeError::Failed("no node owns this repository".into());
        for owner in self.owners(repo) {
            let Some(n) = self.nodes.get(&owner) else { continue };
            match n.call(
                &NodeRequest::Prewarm {
                    tenant: self.tenant.clone(),
                    repo: repo.into(),
                    ref_name: ref_name.into(),
                    memory,
                },
                Duration::from_secs(60),
            ) {
                Ok(r) => return Ok(r),
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}
