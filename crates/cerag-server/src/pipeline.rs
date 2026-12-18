//! The event pipeline (BP-23): code-host events in; fresh generations, pull-request overlays and
//! artefacts out (INC-001 to INC-006, INC-020 to INC-024, ING-040 to ING-046, SEC-035).
//!
//! ```text
//! webhook ─▶ gateway ─▶ CERAG_EVENTS ─▶ router ─▶ CERAG_WORK ─▶ workers (one consumer per priority)
//!                                                  ▲   fetch ─▶ index | overlay | close | artefact
//! reconciliation poller ───────────────────────────┘
//! ```
//!
//! - **Router.** Turns each verified delivery into work items: a push becomes *fetch, then index*; a
//!   pull-request update *fetch, then overlay*; a close *close*; discussion *artefact*. Each item's
//!   deduplication ID is the hash of its content, so a redelivered event adds nothing (INC-002).
//! - **Priorities (INC-003)** are subjects with their own consumer and concurrency: interactive, pull
//!   requests, default branch, other branches, backfill.
//! - **Fetch** brings the repository's bare mirror up to date (branches and pull-request heads), then
//!   publishes the follow-up items.
//! - **Index** is idempotent by commit: generation IDs are content hashes. **Coalescing (INC-004):** an
//!   item waits out a short window, then indexes only if the mirror's ref still points at its commit;
//!   a newer push has superseded it otherwise, and the newer item indexes instead. Intermediate commits
//!   are in the mirror, so their history metadata is available; they are not indexed. Reordered
//!   deliveries are harmless for the same reason.
//! - **Overlays (INC-021, INC-024)** are built over the generation of the pull request's merge base
//!   (indexed first if missing), published as `pull/<n>`, removed when the pull request closes, and
//!   capped per repository with least-recently-updated eviction.
//! - **Artefacts** re-read the pull request or issue from the host and upsert it.
//! - **Reconciliation (INC-001)** compares each repository's refs and recent pull requests with the
//!   catalogue and enqueues work for any difference, at backfill priority: lost webhooks are caught.
//! - **Secret findings (SEC-035)** in newly indexed files are reported to the repository's owners
//!   through the configured [`Notifier`], with path, line and rule, never the secret.
//!
//! The pipeline's stages run in one work stream with a subject per priority and stage; the plan's
//! separate embedding and precise-index stages arrive with BP-29 and BP-45, as new generations of the
//! same commit (INC-005). Classification, parsing, linking and the lexical layer run in one step: the
//! existing ingest builds them together and publishes as soon as they are ready.

use crate::bus::{Bus, BusError, ConsumerSpec, Delivered, StreamSpec};
use cerag_cas::SegmentStore;
use cerag_catalog::artefact::{Artefact, ArtefactKind, Branches, Entry};
use cerag_catalog::{CatalogStore, CommitOverlayOptions, IngestOptions, pull_request_ref};
use cerag_connectors::{Connector, Delivery, Event, RepoName, is_zero_sha};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The stream of verified webhook deliveries.
pub const EVENTS: &str = "CERAG_EVENTS";
/// The work stream.
pub const WORK: &str = "CERAG_WORK";

/// Priority classes, highest first (INC-003).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    /// Pull-request heads and working trees being queried now.
    Interactive,
    /// Other pull-request heads.
    PullRequest,
    /// The default branch.
    DefaultBranch,
    /// Other indexed branches.
    Branch,
    /// Reconciliation, backfill and re-indexing.
    Backfill,
}

impl Priority {
    /// All classes, highest first.
    pub const ALL: [Priority; 5] = [
        Priority::Interactive,
        Priority::PullRequest,
        Priority::DefaultBranch,
        Priority::Branch,
        Priority::Backfill,
    ];

    /// Subject token: `p0` … `p4`.
    pub fn token(self) -> &'static str {
        match self {
            Priority::Interactive => "p0",
            Priority::PullRequest => "p1",
            Priority::DefaultBranch => "p2",
            Priority::Branch => "p3",
            Priority::Backfill => "p4",
        }
    }
}

/// One unit of work.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stage", rename_all = "snake_case")]
pub enum Work {
    /// Bring the mirror up to date, then publish `then`.
    Fetch {
        /// Repository.
        repo: RepoName,
        /// Follow-up items.
        then: Vec<Work>,
    },
    /// Index `commit` for a catalogue ref, unless superseded (INC-004).
    Index {
        /// Repository.
        repo: RepoName,
        /// Catalogue ref (`HEAD` for the default branch).
        ref_name: String,
        /// The host ref it tracks (`refs/heads/main`).
        host_ref: String,
        /// Commit.
        commit: String,
        /// When the event was received (Unix milliseconds), for the coalescing window.
        observed_ms: u64,
    },
    /// Build a pull request's overlay.
    Overlay {
        /// Repository.
        repo: RepoName,
        /// Pull-request number.
        number: u64,
        /// Head commit.
        head: String,
        /// Target branch.
        base_ref: String,
        /// When the event was received (Unix milliseconds).
        observed_ms: u64,
    },
    /// A pull request closed: its overlay expires.
    Close {
        /// Repository.
        repo: RepoName,
        /// Pull-request number.
        number: u64,
    },
    /// A ref was deleted on the host.
    DropRef {
        /// Repository.
        repo: RepoName,
        /// Catalogue ref.
        ref_name: String,
    },
    /// Refresh a pull request or issue.
    Artefact {
        /// Repository.
        repo: RepoName,
        /// Kind.
        kind: ArtefactKind,
        /// Number.
        number: u64,
    },
    /// Compare the host with the catalogue and enqueue the differences.
    Reconcile {
        /// Repository.
        repo: RepoName,
        /// When it was asked for (Unix milliseconds). Part of the deduplication ID: identical items
        /// would otherwise collapse for the work stream's two-minute window, stretching any shorter
        /// reconciliation interval to two minutes.
        #[serde(default)]
        observed_ms: u64,
    },
    /// Re-mirror the repository's read permissions from the host (BP-24, SEC-021).
    Access {
        /// Repository.
        repo: RepoName,
        /// When the change was observed (Unix milliseconds). Part of the deduplication ID, so a
        /// second change within the work stream's window is not mistaken for the first.
        observed_ms: u64,
    },
    /// The repository was deleted, or CERAG lost access: delete everything derived from it (SEC-064,
    /// INC-034).
    Forget {
        /// Repository.
        repo: RepoName,
    },
}

impl Work {
    /// The stage name, a subject token.
    pub fn stage(&self) -> &'static str {
        match self {
            Work::Fetch { .. } => "fetch",
            Work::Index { .. } => "index",
            Work::Overlay { .. } => "overlay",
            Work::Close { .. } => "close",
            Work::DropRef { .. } => "drop",
            Work::Artefact { .. } => "artefact",
            Work::Reconcile { .. } => "reconcile",
            Work::Access { .. } => "access",
            Work::Forget { .. } => "forget",
        }
    }

    /// The repository.
    pub fn repo(&self) -> &RepoName {
        match self {
            Work::Fetch { repo, .. }
            | Work::Index { repo, .. }
            | Work::Overlay { repo, .. }
            | Work::Close { repo, .. }
            | Work::DropRef { repo, .. }
            | Work::Artefact { repo, .. }
            | Work::Reconcile { repo, .. }
            | Work::Access { repo, .. }
            | Work::Forget { repo } => repo,
        }
    }

    /// Deduplication ID: the hash of the item, so identical items collapse.
    pub fn dedup_id(&self) -> String {
        let bytes = serde_json::to_vec(self).unwrap_or_default();
        format!("{}:{}", self.stage(), blake3::hash(&bytes).to_hex())
    }
}

/// The subject a work item is published on.
pub fn work_subject(priority: Priority, w: &Work) -> String {
    format!("cerag.work.{}.{}", priority.token(), w.stage())
}

/// A secret found in a newly indexed file (SEC-035). Never the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretReport {
    /// Repository.
    pub repo: String,
    /// Commit.
    pub commit: String,
    /// Path.
    pub path: String,
    /// 1-based line.
    pub line: u32,
    /// Detection rule.
    pub rule: String,
}

/// Where secret findings go: the repository owners' configured channel (SEC-035).
pub trait Notifier: Send + Sync {
    /// Reports findings for one repository and commit.
    fn report(&self, findings: &[SecretReport]);
}

/// Findings as structured log lines (`tracing`, target `cerag::secrets`).
#[derive(Debug, Default)]
pub struct LogNotifier;

impl Notifier for LogNotifier {
    fn report(&self, findings: &[SecretReport]) {
        for f in findings {
            tracing::warn!(target: "cerag::secrets", repo = %f.repo, commit = %f.commit, path = %f.path,
                line = f.line, rule = %f.rule, "secret found in repository");
        }
    }
}

/// Findings kept in memory (tests).
#[derive(Debug, Default)]
pub struct MemoryNotifier(pub Mutex<Vec<SecretReport>>);

impl Notifier for MemoryNotifier {
    fn report(&self, findings: &[SecretReport]) {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(findings);
    }
}

/// Pipeline settings.
#[derive(Debug, Clone)]
pub struct PipelineOptions {
    /// Bare mirrors live here: `<dir>/<host>/<owner>/<name>.git`.
    pub mirrors: PathBuf,
    /// Pushes to one ref within this window coalesce to the newest (INC-004).
    pub coalesce: Duration,
    /// Live pull-request overlays per repository (INC-024).
    pub max_overlays: usize,
    /// Index every branch, not only the default one.
    pub all_branches: bool,
    /// Worker threads per priority class, highest first.
    pub concurrency: [usize; 5],
    /// Redelivery timeout for work.
    pub ack_wait: Duration,
    /// Attempts before a work item is dropped.
    pub max_deliver: u32,
    /// Where parsing runs.
    pub isolation: cerag_parse::Isolation,
    /// How far back the first reconciliation of a repository looks at pull requests and issues.
    pub first_reconcile_window: Duration,
    /// Repositories the tenant may index (a quota, NFR-062); `None` is unlimited.
    pub max_repos: Option<usize>,
    /// Freshness thresholds for alarms (INC-050).
    pub freshness: cerag_catalog::freshness::Policy,
    /// What makes a change bulk (INC-084).
    pub bulk: crate::fleet::bulk::BulkPolicy,
    /// When to shed work (INC-082).
    pub backpressure: crate::fleet::pressure::Thresholds,
    /// Registry metadata for the package catalogue (INC-040).
    pub registry: Vec<cerag_catalog::packages::RegistryEntry>,
}

impl PipelineOptions {
    /// Defaults with mirrors under `mirrors`.
    pub fn new(mirrors: impl Into<PathBuf>) -> Self {
        Self {
            mirrors: mirrors.into(),
            coalesce: Duration::from_secs(2),
            max_overlays: 50,
            all_branches: false,
            concurrency: [4, 2, 2, 1, 1],
            ack_wait: Duration::from_secs(600),
            max_deliver: 5,
            isolation: Default::default(),
            first_reconcile_window: Duration::from_secs(30 * 86_400),
            max_repos: None,
            freshness: Default::default(),
            bulk: Default::default(),
            backpressure: Default::default(),
            registry: Vec::new(),
        }
    }
}

/// Counters.
#[derive(Debug, Default)]
pub struct PipelineStats {
    /// Backfill items deferred by backpressure (INC-082).
    pub shed: AtomicU64,
    /// Index items deferred by the tenant's indexing quota (INC-083).
    pub throttled: AtomicU64,
    /// Bulk changes indexed lexical layer first (INC-084).
    pub bulk_jobs: AtomicU64,
    /// Package catalogue updates (INC-040).
    pub packages_synced: AtomicU64,
    /// Deliveries routed.
    pub routed: AtomicU64,
    /// Generations published by index items.
    pub indexed: AtomicU64,
    /// Index or overlay items skipped because a newer commit superseded them.
    pub superseded: AtomicU64,
    /// Index or overlay items deferred because the repository is paused (BP-25).
    pub paused: AtomicU64,
    /// Commits recorded as poison after failing every attempt (INC-054).
    pub poisoned: AtomicU64,
    /// Canary runs that failed (INC-053).
    pub canary_failures: AtomicU64,
    /// Overlays published.
    pub overlays: AtomicU64,
    /// Overlays evicted by the cap.
    pub evicted: AtomicU64,
    /// Artefacts written.
    pub artefacts: AtomicU64,
    /// Work items that failed and will be retried.
    pub retried: AtomicU64,
    /// Work items given up on.
    pub failed: AtomicU64,
    /// Permission synchronisations.
    pub access_synced: AtomicU64,
    /// Repositories whose derived data was deleted.
    pub forgotten: AtomicU64,
}

/// What handling a work item decided.
enum Outcome {
    Done,
    Later(Duration),
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The pipeline: its bus, connectors, catalogue and store.
pub struct Pipeline<S: SegmentStore> {
    bus: Arc<dyn Bus>,
    connectors: BTreeMap<String, Arc<dyn Connector>>,
    pub(crate) catalog: Arc<dyn CatalogStore>,
    pub(crate) store: Arc<S>,
    notifier: Arc<dyn Notifier>,
    pub(crate) opts: PipelineOptions,
    pub(crate) alarms: Arc<dyn crate::ops::Alarms>,
    pub(crate) monitor: cerag_catalog::freshness::Monitor,
    default_branches: Mutex<BTreeMap<RepoName, String>>,
    last_reconcile: Mutex<BTreeMap<RepoName, u64>>,
    mirror_locks: Mutex<BTreeMap<RepoName, Arc<Mutex<()>>>>,
    authz: Option<Arc<dyn cerag_authz::AuthzStore>>,
    audit: Arc<dyn cerag_authz::AuditLog>,
    authors: Option<Arc<cerag_authz::Pseudonymiser>>,
    pub(crate) pressure: crate::fleet::pressure::Backpressure,
    pressure_at: Mutex<Option<Instant>>,
    /// The worst default-branch lag seen by the last freshness check, seconds.
    pub(crate) lag_secs: AtomicU64,
    quotas: Option<(String, Arc<crate::fleet::quota::Quotas>)>,
    warm: Option<crate::fleet::hotset::WarmHook>,
    /// Counters.
    pub stats: PipelineStats,
}

impl<S: SegmentStore> std::fmt::Debug for Pipeline<S> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pipeline")
            .field("connectors", &self.connectors.keys().collect::<Vec<_>>())
            .finish()
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

impl<S: SegmentStore + 'static> Pipeline<S> {
    /// A pipeline. Creates its streams and consumers.
    pub fn new(
        bus: Arc<dyn Bus>,
        connectors: Vec<Arc<dyn Connector>>,
        catalog: Arc<dyn CatalogStore>,
        store: Arc<S>,
        notifier: Arc<dyn Notifier>,
        opts: PipelineOptions,
    ) -> Result<Self, BusError> {
        bus.ensure_stream(&StreamSpec {
            name: EVENTS.into(),
            subjects: vec!["cerag.events.>".into()],
            duplicate_window: Duration::from_secs(3600),
            max_age: Duration::from_secs(7 * 86_400),
            work_queue: true,
        })?;
        bus.ensure_stream(&StreamSpec {
            name: WORK.into(),
            subjects: vec!["cerag.work.>".into()],
            duplicate_window: Duration::from_secs(120),
            max_age: Duration::from_secs(7 * 86_400),
            work_queue: true,
        })?;
        bus.ensure_consumer(&ConsumerSpec {
            stream: EVENTS.into(),
            durable: "router".into(),
            filter: "cerag.events.>".into(),
            ack_wait: Duration::from_secs(60),
            max_deliver: opts.max_deliver,
        })?;
        for p in Priority::ALL {
            bus.ensure_consumer(&ConsumerSpec {
                stream: WORK.into(),
                durable: format!("work-{}", p.token()),
                filter: format!("cerag.work.{}.>", p.token()),
                ack_wait: opts.ack_wait,
                max_deliver: opts.max_deliver,
            })?;
        }
        let thresholds = opts.backpressure.clone();
        Ok(Self {
            bus,
            connectors: connectors
                .into_iter()
                .map(|c| (c.host().to_string(), c))
                .collect(),
            catalog,
            store,
            notifier,
            opts,
            default_branches: Mutex::new(BTreeMap::new()),
            last_reconcile: Mutex::new(BTreeMap::new()),
            pressure: crate::fleet::pressure::Backpressure::new(thresholds),
            pressure_at: Mutex::new(None),
            lag_secs: AtomicU64::new(0),
            quotas: None,
            warm: None,
            mirror_locks: Mutex::new(BTreeMap::new()),
            alarms: Arc::new(crate::ops::LogAlarms),
            monitor: Default::default(),
            authz: None,
            audit: Arc::new(cerag_authz::audit::NoAudit),
            authors: None,
            stats: PipelineStats::default(),
        })
    }

    /// Mirrors read permissions into `store` (BP-24): permission events and reconciliation keep it
    /// current, and reconciliation re-reads every repository's permissions.
    pub fn with_permissions(mut self, store: Arc<dyn cerag_authz::AuthzStore>) -> Self {
        self.authz = Some(store);
        self
    }

    /// Builds the audience indexes of a repository with path rules at `commit` (SEC-025), and drops
    /// those no caller can have any more. Nothing to do without a permission store.
    fn build_audiences(&self, mirror: &cerag_git::Repo, name: &str, commit: &str) -> Result<(), String> {
        let Some(authz) = &self.authz else {
            return Ok(());
        };
        let r = crate::paths::build(
            mirror,
            self.store.as_ref(),
            self.catalog.as_ref(),
            authz.as_ref(),
            name,
            commit,
            self.opts.isolation.clone(),
        )?;
        if !r.built.is_empty() || !r.removed.is_empty() {
            tracing::info!(repo = %name, audiences = r.built.len(), removed = r.removed.len(),
                "path-level audience indexes updated");
        }
        Ok(())
    }

    /// Mirrors a repository's path-level rules (SEC-025) and rebuilds its audience indexes at the
    /// indexed `HEAD` at once: a rules change applies to the next call. `None` removes the rules.
    pub fn sync_path_rules(
        &self,
        name: &RepoName,
        rules: Option<&cerag_authz::PathRules>,
    ) -> Result<crate::paths::AudienceReport, String> {
        let authz = self
            .authz
            .as_ref()
            .ok_or("path rules need the permission store (with_permissions)")?;
        let catalog_name = name.catalog_name();
        match rules {
            Some(r) => {
                if r.repo != catalog_name {
                    return Err(format!("the rules are for {}, not {catalog_name}", r.repo));
                }
                authz.put_path_rules(r).map_err(|e| e.0)?;
            }
            None => {
                authz.remove_path_rules(&catalog_name).map_err(|e| e.0)?;
            }
        }
        // Metadata only: how many rules and where they came from, no paths and no logins.
        cerag_authz::audit::record(
            self.audit.as_ref(),
            cerag_authz::AuditEvent {
                actor: "system:pipeline".into(),
                action: "acl.path_rules".into(),
                target: Some(catalog_name.clone()),
                outcome: "ok".into(),
                detail: serde_json::json!({
                    "rules": rules.map_or(0, |r| r.rules.len()),
                    "source": rules.map(|r| r.source.clone()),
                }),
                ..Default::default()
            },
        );
        let Some(head) = self
            .catalog
            .resolve(&catalog_name, "HEAD")
            .map_err(|e| e.to_string())?
            .and_then(|s| self.catalog.generation(&s.generation).ok().flatten())
        else {
            // Not indexed yet: the audiences are built with the first HEAD.
            return Ok(crate::paths::AudienceReport::default());
        };
        let mirror = cerag_git::Repo::open(self.mirror_path(name)).map_err(|e| e.to_string())?;
        crate::paths::build(
            &mirror,
            self.store.as_ref(),
            self.catalog.as_ref(),
            authz.as_ref(),
            &catalog_name,
            &head.commit,
            self.opts.isolation.clone(),
        )
    }

    /// Records permission changes and deletions in `log` (SEC-070).
    pub fn with_audit(mut self, log: Arc<dyn cerag_authz::AuditLog>) -> Self {
        self.audit = log;
        self
    }

    /// Draws index work from `tenant`'s indexing quota (INC-083).
    pub fn with_quotas(mut self, tenant: &str, q: Arc<crate::fleet::quota::Quotas>) -> Self {
        self.quotas = Some((tenant.to_string(), q));
        self
    }

    /// Calls `warm` when a pull request's overlay is built, so query nodes pre-warm it (INC-080).
    pub fn with_prewarm(mut self, warm: crate::fleet::hotset::WarmHook) -> Self {
        self.warm = Some(warm);
        self
    }

    /// The backpressure level, recomputed from the work queue's depth and the index's lag at most once
    /// a second (INC-082).
    pub fn pressure(&self) -> crate::fleet::pressure::Level {
        let mut at = self.pressure_at.lock().unwrap_or_else(|e| e.into_inner());
        if at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return self.pressure.level();
        }
        *at = Some(Instant::now());
        drop(at);
        let depth = self.bus.depth(WORK).ok().flatten().unwrap_or(0);
        let before = self.pressure.level();
        let level = self.pressure.update(crate::fleet::pressure::Signals {
            depth,
            lag_secs: self.lag_secs.load(Ordering::Relaxed),
        });
        let m = &cerag_telemetry::recorder::global().metrics;
        m.set("pipeline.queue_depth", &[], depth as f64);
        m.set("pipeline.backpressure_level", &[], f64::from(level as u8));
        if level != before {
            tracing::warn!(target: "cerag::alerts", kind = "backpressure", from = ?before, to = ?level, depth,
                "backpressure level changed");
        }
        level
    }

    /// Stores artefact authors as pseudonyms (ING-047).
    pub fn with_pseudonyms(mut self, p: Arc<cerag_authz::Pseudonymiser>) -> Self {
        self.authors = Some(p);
        self
    }

    /// The bus.
    pub fn bus(&self) -> &Arc<dyn Bus> {
        &self.bus
    }

    /// The segment store.
    pub fn store(&self) -> &Arc<S> {
        &self.store
    }

    fn connector(&self, repo: &RepoName) -> Result<&Arc<dyn Connector>, String> {
        self.connectors
            .get(&repo.host)
            .ok_or_else(|| format!("no connector for {}", repo.host))
    }

    /// Publishes a verified delivery to the events stream (the gateway's step). Returns whether it was
    /// new (`false`: a duplicate within the window).
    pub fn accept(&self, d: &Delivery) -> Result<bool, BusError> {
        crate::gateway::publish(self.bus.as_ref(), d)
    }

    /// Publishes a work item.
    pub fn enqueue(&self, priority: Priority, w: &Work) -> Result<(), BusError> {
        let data = serde_json::to_vec(w).map_err(|e| BusError(e.to_string()))?;
        self.bus
            .publish(&work_subject(priority, w), &w.dedup_id(), &data)?;
        Ok(())
    }

    fn default_branch(&self, repo: &RepoName) -> Result<String, String> {
        if let Some(b) = self
            .default_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(repo)
        {
            return Ok(b.clone());
        }
        let b = self.connector(repo)?.default_branch(repo).map_err(err)?;
        self.default_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(repo.clone(), b.clone());
        Ok(b)
    }

    /// The catalogue ref and priority for a host ref, or `None` when it is not indexed.
    fn catalog_ref(&self, repo: &RepoName, host_ref: &str) -> Result<Option<(String, Priority)>, String> {
        let Some(branch) = host_ref.strip_prefix("refs/heads/") else {
            return Ok(None);
        };
        if branch == self.default_branch(repo)? {
            return Ok(Some(("HEAD".into(), Priority::DefaultBranch)));
        }
        Ok(self
            .opts
            .all_branches
            .then(|| (host_ref.to_string(), Priority::Branch)))
    }

    /// Work items for one event.
    pub fn route(&self, e: &Event) -> Result<Vec<(Priority, Work)>, String> {
        let t = now_ms();
        Ok(match e {
            Event::Push {
                repo,
                ref_name,
                after,
                ..
            } => match self.catalog_ref(repo, ref_name)? {
                None => Vec::new(),
                Some((cat_ref, _)) if is_zero_sha(after) => vec![(
                    Priority::Branch,
                    Work::DropRef {
                        repo: repo.clone(),
                        ref_name: cat_ref,
                    },
                )],
                Some(_) if !self.within_quota(repo)? => Vec::new(),
                Some((cat_ref, p)) => {
                    self.catalog
                        .observe(&repo.catalog_name(), &cat_ref, after)
                        .map_err(err)?;
                    vec![(
                        p,
                        Work::Fetch {
                            repo: repo.clone(),
                            then: vec![Work::Index {
                                repo: repo.clone(),
                                ref_name: cat_ref,
                                host_ref: ref_name.clone(),
                                commit: after.clone(),
                                observed_ms: t,
                            }],
                        },
                    )]
                }
            },
            Event::PullRequest {
                repo,
                number,
                action,
                head,
                base_ref,
                ..
            } => {
                let artefact = (
                    Priority::PullRequest,
                    Work::Artefact {
                        repo: repo.clone(),
                        kind: ArtefactKind::PullRequest,
                        number: *number,
                    },
                );
                match action.as_str() {
                    "closed" => vec![
                        (
                            Priority::PullRequest,
                            Work::Close {
                                repo: repo.clone(),
                                number: *number,
                            },
                        ),
                        artefact,
                    ],
                    "opened" | "reopened" | "synchronize" | "ready_for_review" | "edited" => {
                        self.catalog
                            .observe(&repo.catalog_name(), &pull_request_ref(*number), head)
                            .map_err(err)?;
                        vec![
                            (
                                Priority::PullRequest,
                                Work::Fetch {
                                    repo: repo.clone(),
                                    then: vec![Work::Overlay {
                                        repo: repo.clone(),
                                        number: *number,
                                        head: head.clone(),
                                        base_ref: base_ref.clone(),
                                        observed_ms: t,
                                    }],
                                },
                            ),
                            artefact,
                        ]
                    }
                    _ => vec![artefact],
                }
            }
            Event::Issue { repo, number, .. } => vec![(
                Priority::Backfill,
                Work::Artefact {
                    repo: repo.clone(),
                    kind: ArtefactKind::Issue,
                    number: *number,
                },
            )],
            Event::Discussion {
                repo,
                number,
                on_pull_request,
            } => vec![(
                Priority::Backfill,
                Work::Artefact {
                    repo: repo.clone(),
                    kind: if *on_pull_request {
                        ArtefactKind::PullRequest
                    } else {
                        ArtefactKind::Issue
                    },
                    number: *number,
                },
            )],
            Event::Repository { repo, action } => {
                let access = (
                    Priority::Interactive,
                    Work::Access {
                        repo: repo.clone(),
                        observed_ms: t,
                    },
                );
                let reconcile = (
                    Priority::Backfill,
                    Work::Reconcile {
                        repo: repo.clone(),
                        observed_ms: t,
                    },
                );
                match action.as_str() {
                    "created" | "added" | "renamed" | "project_create" | "project_rename" => {
                        vec![access, reconcile]
                    }
                    // Visibility changes are permission events (SEC-028).
                    "publicized" | "privatized" | "edited" | "transferred" | "project_transfer"
                    | "project_update" => vec![access, reconcile],
                    // Deleted, or removed from the installation: derived data goes (SEC-064).
                    "deleted" | "removed" | "project_destroy" => {
                        vec![(Priority::Interactive, Work::Forget { repo: repo.clone() })]
                    }
                    _ => Vec::new(),
                }
            }
            // Revocation is urgent: permission work runs at the highest priority (SEC-024).
            Event::Access { repo: Some(repo), .. } => vec![(
                Priority::Interactive,
                Work::Access {
                    repo: repo.clone(),
                    observed_ms: t,
                },
            )],
            Event::Access {
                owner, repo: None, ..
            } => {
                let Some(store) = &self.authz else {
                    return Ok(Vec::new());
                };
                let mut out = Vec::new();
                for host in self.connectors.keys() {
                    for name in store.repos_of_owner(host, owner).map_err(err)? {
                        if let Some(repo) = RepoName::parse(&name) {
                            out.push((Priority::Interactive, Work::Access { repo, observed_ms: t }));
                        }
                    }
                }
                out
            }
        })
    }

    /// Routes up to `max` deliveries from the events stream. Returns how many were handled.
    pub fn route_once(&self, max: usize, wait: Duration) -> Result<usize, BusError> {
        let batch = self.bus.fetch(EVENTS, "router", max, wait)?;
        let n = batch.len();
        for d in batch {
            let delivery: Delivery = match serde_json::from_slice(&d.data) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!(error = %e, "dropping an unreadable delivery");
                    self.bus.term(&d)?;
                    continue;
                }
            };
            let mut ok = true;
            for e in &delivery.events {
                match self.route(e) {
                    Ok(items) => {
                        for (p, w) in items {
                            if let Err(e) = self.enqueue(p, &w) {
                                tracing::warn!(error = %e, "enqueue failed");
                                ok = false;
                            }
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, delivery = %delivery.id, "routing failed");
                        ok = false;
                    }
                }
            }
            if ok {
                self.stats.routed.fetch_add(1, Ordering::Relaxed);
                self.bus.ack(&d)?;
            } else {
                self.bus.nak(&d, backoff(d.attempt))?;
            }
        }
        Ok(n)
    }

    /// Runs up to `max` work items of one priority. Returns how many were handled.
    pub fn work_once(&self, priority: Priority, max: usize, wait: Duration) -> Result<usize, BusError> {
        let batch = self
            .bus
            .fetch(WORK, &format!("work-{}", priority.token()), max, wait)?;
        let n = batch.len();
        for d in batch {
            self.run_item(priority, &d)?;
        }
        Ok(n)
    }

    fn run_item(&self, priority: Priority, d: &Delivered) -> Result<(), BusError> {
        let w: Work = match serde_json::from_slice(&d.data) {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(error = %e, "dropping an unreadable work item");
                return self.bus.term(d);
            }
        };
        let span = cerag_telemetry::spans::internal("pipeline", w.stage());
        let _e = span.enter();
        match self.handle(priority, &w) {
            Ok(Outcome::Done) => self.bus.ack(d),
            Ok(Outcome::Later(delay)) => self.bus.nak(d, delay),
            Err(e) if d.attempt >= self.opts.max_deliver => {
                self.stats.failed.fetch_add(1, Ordering::Relaxed);
                tracing::error!(error = %e, stage = w.stage(), repo = %w.repo(), "work item failed; giving up");
                self.record_poison(&w, &e);
                self.bus.term(d)
            }
            Err(e) => {
                self.stats.retried.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(error = %e, stage = w.stage(), repo = %w.repo(), attempt = d.attempt, "work item failed; retrying");
                self.bus.nak(d, backoff(d.attempt))
            }
        }
    }

    fn handle(&self, priority: Priority, w: &Work) -> Result<Outcome, String> {
        // Backfill is shed first under load; permission changes and deletions are never deferred.
        if priority == Priority::Backfill
            && !matches!(w, Work::Access { .. } | Work::Forget { .. })
            && !self.pressure().admits(crate::fleet::pressure::Stage::Backfill)
        {
            self.stats.shed.fetch_add(1, Ordering::Relaxed);
            cerag_telemetry::recorder::count("pipeline.shed", &[], 1);
            return Ok(Outcome::Later(Duration::from_secs(30)));
        }
        if let (Some((tenant, q)), Work::Index { .. } | Work::Overlay { .. }) = (&self.quotas, w)
            && let Err(r) = q.index(tenant)
        {
            self.stats.throttled.fetch_add(1, Ordering::Relaxed);
            cerag_telemetry::recorder::count("quota.refused", &[("quota", r.what)], 1);
            return Ok(Outcome::Later(r.retry_after.max(Duration::from_millis(100))));
        }
        match w {
            Work::Fetch { repo, then } => {
                self.fetch(repo, then)?;
                for t in then {
                    self.enqueue(priority, t).map_err(err)?;
                }
                Ok(Outcome::Done)
            }
            Work::Index {
                repo,
                ref_name,
                host_ref,
                commit,
                observed_ms,
            } => self.index(priority, repo, ref_name, host_ref, commit, *observed_ms),
            Work::Overlay {
                repo,
                number,
                head,
                base_ref,
                observed_ms,
            } => self.overlay(priority, repo, *number, head, base_ref, *observed_ms),
            Work::Close { repo, number } => {
                let name = repo.catalog_name();
                self.catalog
                    .delete_ref(&name, &pull_request_ref(*number))
                    .map_err(err)?;
                self.catalog
                    .delete_ref(&name, &format!("{}/base", pull_request_ref(*number)))
                    .map_err(err)?;
                Ok(Outcome::Done)
            }
            Work::DropRef { repo, ref_name } => {
                self.catalog
                    .delete_ref(&repo.catalog_name(), ref_name)
                    .map_err(err)?;
                Ok(Outcome::Done)
            }
            Work::Artefact { repo, kind, number } => {
                self.artefact(repo, *kind, *number)?;
                Ok(Outcome::Done)
            }
            Work::Reconcile { repo, .. } => {
                self.reconcile(repo)?;
                Ok(Outcome::Done)
            }
            Work::Access { repo, .. } => {
                self.sync_access(repo)?;
                Ok(Outcome::Done)
            }
            Work::Forget { repo } => {
                self.forget(repo, "system:pipeline")?;
                Ok(Outcome::Done)
            }
        }
    }

    /// Re-reads a repository's read permissions from the host and mirrors them (SEC-021). A
    /// repository the host no longer shows becomes unreadable; its data stays until a deletion event
    /// or an administrator removes it.
    pub fn sync_access(&self, repo: &RepoName) -> Result<(), String> {
        let Some(store) = &self.authz else {
            return Ok(());
        };
        let name = repo.catalog_name();
        let before = store.access(&name).map_err(err)?;
        let after = match self.connector(repo)?.access(repo) {
            Ok(h) => Some(cerag_authz::RepoAccess {
                repo: name.clone(),
                host: repo.host.clone(),
                owner: repo.owner.clone(),
                visibility: match h.visibility {
                    cerag_connectors::ReadVisibility::Public => cerag_authz::Visibility::Public,
                    cerag_connectors::ReadVisibility::AnyUser => cerag_authz::Visibility::Authenticated,
                    cerag_connectors::ReadVisibility::Listed => cerag_authz::Visibility::Private,
                },
                readers: cerag_authz::acl::normalise_readers(h.readers),
                synced_at: now_ms() / 1000,
            }),
            Err(cerag_connectors::ConnectorError::NotFound(_)) => None,
            Err(e) => return Err(e.to_string()),
        };
        match &after {
            Some(a) => store.put_access(a).map_err(err)?,
            None => {
                store.remove_access(&name).map_err(err)?;
            }
        }
        self.stats.access_synced.fetch_add(1, Ordering::Relaxed);
        let removed: Vec<&String> = match (&before, &after) {
            (Some(b), Some(a)) => b.readers.difference(&a.readers).collect(),
            (Some(b), None) => b.readers.iter().collect(),
            _ => Vec::new(),
        };
        let changed = before.as_ref().map(|b| (b.visibility, &b.readers))
            != after.as_ref().map(|a| (a.visibility, &a.readers));
        if changed {
            cerag_authz::audit::record(
                self.audit.as_ref(),
                cerag_authz::AuditEvent {
                    actor: "system:pipeline".into(),
                    action: "acl.sync".into(),
                    target: Some(name.clone()),
                    outcome: "ok".into(),
                    detail: serde_json::json!({
                        "visibility": after.as_ref().map(|a| a.visibility.as_str()),
                        "readers": after.as_ref().map_or(0, |a| a.readers.len()),
                        "revoked": removed.len(),
                        "unreachable": after.is_none(),
                    }),
                    ..Default::default()
                },
            );
        }
        Ok(())
    }

    /// Deletes everything derived from a repository: its catalogue entries (generations, refs,
    /// history, observations, overlays, artefacts), its permissions and its mirror (SEC-064,
    /// INC-034). Segments it alone referenced are reclaimed by the next garbage collection. Returns
    /// the deletion report, which is also audited.
    pub fn forget(&self, repo: &RepoName, actor: &str) -> Result<crate::governance::DeletionReport, String> {
        let name = repo.catalog_name();
        let mut report = crate::governance::DeletionReport::start("repository", &name, actor);
        if let Some(store) = &self.authz {
            report.count("permissions", u64::from(store.remove_access(&name).map_err(err)?));
        }
        for (k, v) in self.catalog.purge_repo(&name).map_err(err)? {
            report.count(&k, v);
        }
        let mirror = self.mirror_path(repo);
        {
            let lock = self.mirror_lock(repo);
            let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
            let bytes = crate::governance::dir_bytes(&mirror);
            match std::fs::remove_dir_all(&mirror) {
                Ok(()) => report.count("mirror_bytes", bytes),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => report.count("mirror_bytes", 0),
                Err(e) => return Err(format!("removing the mirror {}: {e}", mirror.display())),
            }
        }
        self.default_branches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(repo);
        self.last_reconcile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(repo);
        report.note("segments only this repository used are reclaimed by the next garbage collection");
        let report = report.finish();
        self.stats.forgotten.fetch_add(1, Ordering::Relaxed);
        tracing::info!(target: "cerag::governance", repo = %name, report = %serde_json::to_string(&report).unwrap_or_default(),
            "repository data deleted");
        cerag_authz::audit::record(
            self.audit.as_ref(),
            cerag_authz::AuditEvent {
                actor: actor.into(),
                action: "repo.delete".into(),
                target: Some(name),
                outcome: "ok".into(),
                detail: serde_json::to_value(&report).unwrap_or_default(),
                ..Default::default()
            },
        );
        Ok(report)
    }

    /// The bare mirror's path.
    pub fn mirror_path(&self, repo: &RepoName) -> PathBuf {
        let mut p = self.opts.mirrors.join(&repo.host);
        for part in repo.owner.split('/') {
            p = p.join(part);
        }
        p.join(format!("{}.git", repo.name))
    }

    fn mirror_lock(&self, repo: &RepoName) -> Arc<Mutex<()>> {
        self.mirror_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(repo.clone())
            .or_default()
            .clone()
    }

    /// Brings the mirror up to date. Always fetches, even when the commits are present: the mirror's
    /// refs decide supersession, so they must reflect the host.
    fn fetch(&self, repo: &RepoName, _then: &[Work]) -> Result<(), String> {
        let lock = self.mirror_lock(repo);
        let _g = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mirror = cerag_git::Repo::open_or_init_bare(&self.mirror_path(repo)).map_err(err)?;
        let auth = self.connector(repo)?.fetch_auth(repo).map_err(err)?;
        let refspecs: Vec<&str> = auth.refspecs.iter().map(String::as_str).collect();
        mirror
            .fetch_from(&auth.url, &refspecs, auth.header.as_deref())
            .map_err(err)
    }

    pub(crate) fn mirror(&self, repo: &RepoName) -> Result<cerag_git::Repo, String> {
        cerag_git::Repo::open(self.mirror_path(repo)).map_err(err)
    }

    fn index(
        &self,
        priority: Priority,
        repo: &RepoName,
        ref_name: &str,
        host_ref: &str,
        commit: &str,
        observed_ms: u64,
    ) -> Result<Outcome, String> {
        let ready = observed_ms + self.opts.coalesce.as_millis() as u64;
        let now = now_ms();
        if now < ready {
            return Ok(Outcome::Later(Duration::from_millis(ready - now)));
        }
        let name = repo.catalog_name();
        if let Some(wait) = self.held(&name, commit)? {
            return Ok(wait);
        }
        let mirror = self.mirror(repo)?;
        if !mirror.has_commit(commit) {
            // The mirror is behind (a reconciliation item, or a fetch that raced): fetch first.
            self.enqueue(
                priority,
                &Work::Fetch {
                    repo: repo.clone(),
                    then: vec![Work::Index {
                        repo: repo.clone(),
                        ref_name: ref_name.into(),
                        host_ref: host_ref.into(),
                        commit: commit.into(),
                        observed_ms,
                    }],
                },
            )
            .map_err(err)?;
            return Ok(Outcome::Done);
        }
        // Superseded: the host's ref has moved on since this push (INC-004).
        if mirror.resolve(host_ref).ok().as_deref() != Some(commit) {
            self.stats.superseded.fetch_add(1, Ordering::Relaxed);
            return Ok(Outcome::Done);
        }
        let previous = self
            .catalog
            .resolve(&name, ref_name)
            .map_err(err)?
            .and_then(|s| self.catalog.generation(&s.generation).ok().flatten());
        if previous.as_ref().is_some_and(|g| g.commit == commit) {
            return Ok(Outcome::Done);
        }
        let opts = IngestOptions {
            repo_name: name.clone(),
            rev: commit.into(),
            ref_name: ref_name.into(),
            config_hash: "pipeline".into(),
            isolation: self.opts.isolation.clone(),
        };
        let bulk = match &previous {
            Some(p) => self.detect_bulk(&mirror, &p.commit, commit)?,
            None => None,
        };
        let report = match bulk {
            Some(job) => self.bulk_index(&mirror, &name, &opts, job)?,
            None => cerag_catalog::ingest_into(&mirror, self.store.as_ref(), self.catalog.as_ref(), &opts)
                .map_err(err)?,
        };
        self.stats.indexed.fetch_add(1, Ordering::Relaxed);
        self.report_secrets(&name, commit, previous.as_ref(), &report.generation)?;
        if ref_name == "HEAD" {
            self.run_canaries(&name, &report.generation);
            self.sync_packages(&mirror, &report.generation);
            self.build_audiences(&mirror, &name, commit)?;
        }
        Ok(Outcome::Done)
    }

    /// The bulk job for moving a ref from `old` to `new`, when the change is bulk (INC-084).
    fn detect_bulk(
        &self,
        mirror: &cerag_git::Repo,
        old: &str,
        new: &str,
    ) -> Result<Option<crate::fleet::bulk::BulkJob>, String> {
        use crate::fleet::bulk;
        let (Ok(a), Ok(b)) = (mirror.ls_tree(old), mirror.ls_tree(new)) else {
            return Ok(None);
        };
        let d = bulk::diff(&a, &b, &self.opts.bulk);
        let parents = mirror
            .changes(new, None, 1)
            .ok()
            .and_then(|c| c.first().map(|c| c.parents.len()))
            .unwrap_or(1);
        Ok(
            bulk::classify(&d, parents, &self.opts.bulk).map(|kind| bulk::BulkJob {
                commit: new.into(),
                ref_name: String::new(),
                kind,
                diff: d,
                phase: "lexical".into(),
                started: crate::ops::now(),
                lexical_ms: None,
                done_ms: None,
            }),
        )
    }

    /// Indexes a bulk change lexical layer first, recording progress as `bulk:<commit>` (INC-084).
    fn bulk_index(
        &self,
        mirror: &cerag_git::Repo,
        name: &str,
        opts: &IngestOptions,
        mut job: crate::fleet::bulk::BulkJob,
    ) -> Result<cerag_catalog::IngestReport, String> {
        let key = crate::fleet::bulk::key(&job.commit);
        job.ref_name = opts.ref_name.clone();
        let save = |job: &crate::fleet::bulk::BulkJob| -> Result<(), String> {
            self.catalog
                .put_meta(name, &key, &serde_json::to_string(job).map_err(err)?)
                .map_err(err)
        };
        tracing::info!(repo = %name, commit = %job.commit, kind = ?job.kind, files = job.diff.changed(),
            "bulk change: indexing lexical layer first");
        save(&job)?;
        let started = Instant::now();
        cerag_catalog::ingest_lexical_first(mirror, self.store.as_ref(), self.catalog.as_ref(), opts)
            .map_err(err)?;
        job.phase = "graph".into();
        job.lexical_ms = Some(started.elapsed().as_millis() as u64);
        save(&job)?;
        let report = cerag_catalog::ingest_into(mirror, self.store.as_ref(), self.catalog.as_ref(), opts)
            .map_err(err)?;
        job.phase = "done".into();
        job.done_ms = Some(started.elapsed().as_millis() as u64);
        save(&job)?;
        self.stats.bulk_jobs.fetch_add(1, Ordering::Relaxed);
        tracing::info!(repo = %name, commit = %job.commit, lexical_ms = job.lexical_ms, done_ms = job.done_ms,
            "bulk change indexed");
        Ok(report)
    }

    /// Records the packages a new default-branch generation produces, from its manifests, the
    /// repository's release tags and registry metadata (INC-040). Failures are logged, not fatal.
    fn sync_packages(&self, mirror: &cerag_git::Repo, rec: &cerag_catalog::GenerationRecord) {
        let refs = mirror.refs().unwrap_or_default();
        match cerag_catalog::packages::sync(
            self.store.as_ref(),
            self.catalog.as_ref(),
            rec,
            &refs,
            &self.opts.registry,
        ) {
            Ok(_) => {
                self.stats.packages_synced.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => tracing::warn!(repo = %rec.repo, error = %e, "package catalogue not updated"),
        }
    }

    /// Whether index work for `commit` must wait (the repository is paused) or be skipped (the commit
    /// is poison). Paused work is deferred, not dropped, so the ref falls behind visibly and freshness
    /// alarms fire (BP-25).
    fn held(&self, repo: &str, commit: &str) -> Result<Option<Outcome>, String> {
        if self
            .catalog
            .meta(repo, crate::ops::PAUSED)
            .map_err(err)?
            .is_some()
        {
            self.stats.paused.fetch_add(1, Ordering::Relaxed);
            return Ok(Some(Outcome::Later(Duration::from_secs(30))));
        }
        if self
            .catalog
            .meta(repo, &format!("{}{commit}", crate::ops::POISON))
            .map_err(err)?
            .is_some()
        {
            tracing::info!(repo = %repo, commit = %commit, "skipping a poison commit");
            return Ok(Some(Outcome::Done));
        }
        Ok(None)
    }

    /// Reports secrets in files that are new in `generation` (SEC-035).
    fn report_secrets(
        &self,
        repo: &str,
        commit: &str,
        previous: Option<&cerag_catalog::GenerationRecord>,
        generation: &cerag_catalog::GenerationRecord,
    ) -> Result<(), String> {
        if generation.stats.secret_findings == 0 {
            return Ok(());
        }
        let store = self.store.as_ref();
        let new_root = generation.root().ok_or("malformed root")?;
        let changed: Vec<(String, cerag_catalog::FileRecord)> = match previous.and_then(|p| p.root()) {
            Some(old_root) => {
                let mut out = Vec::new();
                for c in cerag_catalog::manifest::diff(store, &old_root, &new_root).map_err(err)? {
                    let path = match c {
                        cerag_catalog::Change::Added(p) | cerag_catalog::Change::Modified(p) => p,
                        cerag_catalog::Change::Removed(_) => continue,
                    };
                    if let Some(rec) =
                        cerag_catalog::manifest::lookup(store, &new_root, &path).map_err(err)?
                    {
                        out.push((path, rec));
                    }
                }
                out
            }
            None => cerag_catalog::manifest::files(store, &new_root).map_err(err)?,
        };
        let mut findings = Vec::new();
        for (path, rec) in changed {
            let Some((_, key)) = rec
                .segments
                .iter()
                .find(|(n, _)| n == cerag_catalog::ingest::SCAN_SEGMENT)
            else {
                continue;
            };
            let Some(scan) = store.get::<cerag_catalog::BlobScan>(key).map_err(err)? else {
                continue;
            };
            for s in &scan.scan.secrets {
                findings.push(SecretReport {
                    repo: repo.into(),
                    commit: commit.into(),
                    path: path.clone(),
                    line: s.line,
                    rule: s.rule.clone(),
                });
            }
        }
        if !findings.is_empty() {
            self.notifier.report(&findings);
        }
        Ok(())
    }

    fn pr_mirror_ref(&self, repo: &RepoName, number: u64) -> Result<String, String> {
        let auth = self.connector(repo)?.fetch_auth(repo).map_err(err)?;
        Ok(auth.pull_ref.replace("{n}", &number.to_string()))
    }

    fn overlay(
        &self,
        priority: Priority,
        repo: &RepoName,
        number: u64,
        head: &str,
        base_ref: &str,
        observed_ms: u64,
    ) -> Result<Outcome, String> {
        let ready = observed_ms + self.opts.coalesce.as_millis() as u64;
        let now = now_ms();
        if now < ready {
            return Ok(Outcome::Later(Duration::from_millis(ready - now)));
        }
        if let Some(wait) = self.held(&repo.catalog_name(), head)? {
            return Ok(wait);
        }
        let mirror = self.mirror(repo)?;
        let pr_ref = self.pr_mirror_ref(repo, number)?;
        if !mirror.has_commit(head) {
            self.enqueue(
                priority,
                &Work::Fetch {
                    repo: repo.clone(),
                    then: vec![Work::Overlay {
                        repo: repo.clone(),
                        number,
                        head: head.into(),
                        base_ref: base_ref.into(),
                        observed_ms,
                    }],
                },
            )
            .map_err(err)?;
            return Ok(Outcome::Done);
        }
        if mirror.resolve(&pr_ref).ok().as_deref() != Some(head) {
            self.stats.superseded.fetch_add(1, Ordering::Relaxed);
            return Ok(Outcome::Done);
        }
        let name = repo.catalog_name();
        let ref_name = pull_request_ref(number);
        let current = self
            .catalog
            .resolve(&name, &ref_name)
            .map_err(err)?
            .and_then(|s| self.catalog.generation(&s.generation).ok().flatten());
        if current.as_ref().is_some_and(|g| g.commit == head) {
            return Ok(Outcome::Done);
        }
        let base_tip = mirror.resolve(&format!("refs/heads/{base_ref}")).map_err(err)?;
        let merge_base = mirror.merge_base(head, &base_tip).map_err(err)?;
        if cerag_catalog::overlay::base_generation(self.catalog.as_ref(), &name, &merge_base)
            .map_err(err)?
            .is_none()
        {
            cerag_catalog::ingest_into(
                &mirror,
                self.store.as_ref(),
                self.catalog.as_ref(),
                &IngestOptions {
                    repo_name: name.clone(),
                    rev: merge_base.clone(),
                    ref_name: format!("{ref_name}/base"),
                    config_hash: "pipeline".into(),
                    isolation: self.opts.isolation.clone(),
                },
            )
            .map_err(err)?;
        }
        cerag_catalog::commit_overlay(
            &mirror,
            self.store.as_ref(),
            self.catalog.as_ref(),
            &CommitOverlayOptions {
                repo_name: name.clone(),
                ref_name: ref_name.clone(),
                base_commit: merge_base,
                head_commit: head.into(),
                isolation: self.opts.isolation.clone(),
            },
        )
        .map_err(err)?;
        self.stats.overlays.fetch_add(1, Ordering::Relaxed);
        self.evict_overlays(&name)?;
        if let Some(w) = &self.warm {
            w(&crate::fleet::hotset::Warm::PullRequest {
                repo: name.clone(),
                number,
            });
        }
        Ok(Outcome::Done)
    }

    /// Keeps at most `max_overlays` pull-request overlays, evicting the least recently updated
    /// (INC-024). An evicted overlay is rebuilt on its next update or on demand.
    fn evict_overlays(&self, repo: &str) -> Result<(), String> {
        let mut live: Vec<(u64, String)> = Vec::new();
        for (r, _) in self.catalog.refs(repo).map_err(err)? {
            if r.starts_with("pull/") && !r.ends_with("/base") {
                let at = self
                    .catalog
                    .history(repo, &r)
                    .map_err(err)?
                    .last()
                    .map(|m| m.at)
                    .unwrap_or(0);
                live.push((at, r));
            }
        }
        if live.len() <= self.opts.max_overlays {
            return Ok(());
        }
        live.sort();
        let excess = live.len() - self.opts.max_overlays;
        for (_, r) in live.into_iter().take(excess) {
            self.catalog.delete_ref(repo, &r).map_err(err)?;
            self.catalog.delete_ref(repo, &format!("{r}/base")).map_err(err)?;
            self.stats.evicted.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    fn artefact(&self, repo: &RepoName, kind: ArtefactKind, number: u64) -> Result<(), String> {
        let c = self.connector(repo)?;
        let a = match kind {
            ArtefactKind::PullRequest => {
                from_pull_request(&repo.catalog_name(), &c.pull_request(repo, number).map_err(err)?)
            }
            ArtefactKind::Issue => from_issue(&repo.catalog_name(), &c.issue(repo, number).map_err(err)?),
        };
        let a = match &self.authors {
            Some(p) => pseudonymise_artefact(a, p),
            None => a,
        };
        if self.catalog.put_artefact(&a).map_err(err)? {
            self.stats.artefacts.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Compares the host with the catalogue and enqueues the differences at backfill priority.
    pub fn reconcile(&self, repo: &RepoName) -> Result<usize, String> {
        // Permissions are re-read on every reconciliation: the hard bound on revocation (SEC-024).
        self.sync_access(repo)?;
        let c = self.connector(repo)?;
        let name = repo.catalog_name();
        let mut queued = 0;
        let mut index = Vec::new();
        for r in c.refs(repo).map_err(err)? {
            let Some((cat_ref, _)) = self.catalog_ref(repo, &r.name)? else {
                continue;
            };
            let indexed = self
                .catalog
                .resolve(&name, &cat_ref)
                .map_err(err)?
                .and_then(|s| self.catalog.generation(&s.generation).ok().flatten())
                .map(|g| g.commit);
            if indexed.as_deref() != Some(r.commit.as_str()) {
                self.catalog.observe(&name, &cat_ref, &r.commit).map_err(err)?;
                index.push(Work::Index {
                    repo: repo.clone(),
                    ref_name: cat_ref,
                    host_ref: r.name.clone(),
                    commit: r.commit.clone(),
                    observed_ms: 0,
                });
            }
        }
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let since = self
            .last_reconcile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(repo)
            .copied()
            .unwrap_or_else(|| started.saturating_sub(self.opts.first_reconcile_window.as_secs()));
        let mut follow = Vec::new();
        for n in c.pull_requests(repo, Some(since)).map_err(err)? {
            let pr = c.pull_request(repo, n).map_err(err)?;
            let overlay = self
                .catalog
                .resolve(&name, &pull_request_ref(n))
                .map_err(err)?
                .and_then(|s| self.catalog.generation(&s.generation).ok().flatten())
                .map(|g| g.commit);
            match pr.state {
                cerag_connectors::State::Open if overlay.as_deref() != Some(pr.head_commit.as_str()) => {
                    self.catalog
                        .observe(&name, &pull_request_ref(n), &pr.head_commit)
                        .map_err(err)?;
                    index.push(Work::Overlay {
                        repo: repo.clone(),
                        number: n,
                        head: pr.head_commit.clone(),
                        base_ref: pr.base_ref.clone(),
                        observed_ms: 0,
                    });
                }
                cerag_connectors::State::Closed | cerag_connectors::State::Merged if overlay.is_some() => {
                    follow.push(Work::Close {
                        repo: repo.clone(),
                        number: n,
                    });
                }
                _ => {}
            }
            if self
                .catalog
                .put_artefact(&from_pull_request(&name, &pr))
                .map_err(err)?
            {
                self.stats.artefacts.fetch_add(1, Ordering::Relaxed);
            }
        }
        for n in c.issues(repo, Some(since)).map_err(err)? {
            follow.push(Work::Artefact {
                repo: repo.clone(),
                kind: ArtefactKind::Issue,
                number: n,
            });
        }
        if !index.is_empty() {
            queued += index.len();
            self.enqueue(
                Priority::Backfill,
                &Work::Fetch {
                    repo: repo.clone(),
                    then: index,
                },
            )
            .map_err(err)?;
        }
        for w in &follow {
            self.enqueue(Priority::Backfill, w).map_err(err)?;
        }
        queued += follow.len();
        self.last_reconcile
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(repo.clone(), started.saturating_sub(60));
        Ok(queued)
    }

    /// Routes and works until nothing is left (tests and one-shot runs). Returns items handled.
    pub fn drain(&self, idle: Duration) -> Result<usize, BusError> {
        let mut total = 0;
        let mut quiet_since = Instant::now();
        loop {
            let mut n = self.route_once(64, Duration::ZERO)?;
            for p in Priority::ALL {
                n += self.work_once(p, 16, Duration::ZERO)?;
            }
            total += n;
            if n > 0 {
                quiet_since = Instant::now();
            } else if quiet_since.elapsed() >= idle {
                return Ok(total);
            } else {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    /// Runs the router and the workers on threads until `stop` is set.
    pub fn run(self: &Arc<Self>, stop: Arc<AtomicBool>) -> Vec<std::thread::JoinHandle<()>> {
        let mut handles = Vec::new();
        let poll = Duration::from_millis(500);
        {
            let (me, stop) = (self.clone(), stop.clone());
            handles.push(std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    if let Err(e) = me.route_once(64, poll) {
                        tracing::warn!(error = %e, "router");
                        std::thread::sleep(poll);
                    }
                }
            }));
        }
        for (i, p) in Priority::ALL.into_iter().enumerate() {
            for _ in 0..self.opts.concurrency[i].max(1) {
                let (me, stop) = (self.clone(), stop.clone());
                handles.push(std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        if let Err(e) = me.work_once(p, 1, poll) {
                            tracing::warn!(error = %e, priority = p.token(), "worker");
                            std::thread::sleep(poll);
                        }
                    }
                }));
            }
        }
        handles
    }

    /// Enqueues reconciliation for `repos` every `every` until `stop` is set (INC-001).
    pub fn reconcile_every(
        self: &Arc<Self>,
        repos: Vec<RepoName>,
        every: Duration,
        stop: Arc<AtomicBool>,
    ) -> std::thread::JoinHandle<()> {
        let me = self.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                for r in &repos {
                    let w = Work::Reconcile {
                        repo: r.clone(),
                        observed_ms: now_ms(),
                    };
                    if let Err(e) = me.enqueue(Priority::Backfill, &w) {
                        tracing::warn!(error = %e, repo = %r, "reconciliation");
                    }
                }
                // Repositories learned from events but not configured still get their permissions
                // re-read: the reconciliation bound applies to every mirrored repository (SEC-024).
                if let Some(store) = &me.authz {
                    match store.mirrored() {
                        Ok(names) => {
                            for name in names {
                                let Some(r) = RepoName::parse(&name) else { continue };
                                if !repos.contains(&r)
                                    && let Err(e) = me.enqueue(
                                        Priority::Backfill,
                                        &Work::Access {
                                            repo: r,
                                            observed_ms: now_ms(),
                                        },
                                    )
                                {
                                    tracing::warn!(error = %e, "permission reconciliation");
                                }
                            }
                        }
                        Err(e) => tracing::warn!(error = %e, "permission reconciliation"),
                    }
                }
                let until = Instant::now() + every;
                while Instant::now() < until && !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        })
    }
}

/// An artefact with every author replaced by its pseudonym (ING-047).
pub fn pseudonymise_artefact(mut a: Artefact, p: &cerag_authz::Pseudonymiser) -> Artefact {
    a.author = p.name(&a.author);
    for e in &mut a.entries {
        e.author = p.name(&e.author);
    }
    a
}

/// Copies a repository's pull requests and issues updated since `since` (all when `None`) into
/// `catalog` under `catalog_name` (local mode: `cerag issues sync`). Returns (pull requests, issues).
pub fn sync_artefacts(
    connector: &dyn Connector,
    repo: &RepoName,
    catalog: &dyn CatalogStore,
    catalog_name: &str,
    since: Option<u64>,
) -> Result<(usize, usize), String> {
    let mut n = (0, 0);
    for number in connector.pull_requests(repo, since).map_err(err)? {
        let pr = connector.pull_request(repo, number).map_err(err)?;
        catalog
            .put_artefact(&from_pull_request(catalog_name, &pr))
            .map_err(err)?;
        n.0 += 1;
    }
    for number in connector.issues(repo, since).map_err(err)? {
        let i = connector.issue(repo, number).map_err(err)?;
        catalog.put_artefact(&from_issue(catalog_name, &i)).map_err(err)?;
        n.1 += 1;
    }
    Ok(n)
}

/// Retry delay after a failure: 1, 2, 4, … seconds, at most a minute.
fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(1u64 << attempt.saturating_sub(1).min(6)).min(Duration::from_secs(60))
}

fn assoc(a: cerag_connectors::Association) -> String {
    serde_json::to_value(a)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_else(|| "none".into())
}

fn entry_of(c: &cerag_connectors::Comment) -> Entry {
    Entry {
        id: c.id.clone(),
        entry: if c.path.is_some() {
            "review_comment"
        } else {
            "comment"
        }
        .into(),
        author: c.author.login.clone(),
        association: assoc(c.author.association),
        trust: c.author.association.trust(),
        text: c.body.body.clone(),
        truncated_from: c.body.truncated_from,
        state: None,
        path: c.path.clone(),
        line: c.line,
        commit: c.commit.clone(),
        at: c.created_at,
    }
}

fn state_str(s: cerag_connectors::State) -> String {
    match s {
        cerag_connectors::State::Open => "open",
        cerag_connectors::State::Closed => "closed",
        cerag_connectors::State::Merged => "merged",
    }
    .into()
}

/// A pull request as an artefact.
pub fn from_pull_request(catalog_name: &str, pr: &cerag_connectors::PullRequest) -> Artefact {
    let mut entries = vec![Entry {
        id: "body".into(),
        entry: "body".into(),
        author: pr.author.login.clone(),
        association: assoc(pr.author.association),
        trust: pr.author.association.trust(),
        text: format!("{}\n\n{}", pr.title.body, pr.body.body),
        truncated_from: pr.body.truncated_from,
        state: None,
        path: None,
        line: None,
        commit: None,
        at: 0,
    }];
    for r in &pr.reviews {
        entries.push(Entry {
            id: r.id.clone(),
            entry: "review".into(),
            author: r.author.login.clone(),
            association: assoc(r.author.association),
            trust: r.author.association.trust(),
            text: r.body.body.clone(),
            truncated_from: r.body.truncated_from,
            state: serde_json::to_value(r.state)
                .ok()
                .and_then(|v| v.as_str().map(String::from)),
            path: None,
            line: None,
            commit: r.commit.clone(),
            at: r.submitted_at,
        });
    }
    entries.extend(pr.comments.iter().map(entry_of));
    entries[1..].sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    let mut links: Vec<String> = pr.linked_issues.iter().map(|n| format!("#{n}")).collect();
    links.extend(pr.merge_commit.iter().cloned());
    Artefact {
        repo: catalog_name.to_string(),
        kind: ArtefactKind::PullRequest,
        number: pr.number,
        title: pr.title.body.clone(),
        state: state_str(pr.state),
        author: pr.author.login.clone(),
        association: assoc(pr.author.association),
        labels: pr.labels.clone(),
        links,
        branches: Some(Branches {
            base_ref: pr.base_ref.clone(),
            base_commit: pr.base_commit.clone(),
            head_ref: pr.head_ref.clone(),
            head_commit: pr.head_commit.clone(),
            merge_commit: pr.merge_commit.clone(),
        }),
        changed_files: pr.changed_files.clone(),
        entries,
        updated_at: pr.updated_at,
    }
}

/// An issue as an artefact.
pub fn from_issue(catalog_name: &str, i: &cerag_connectors::Issue) -> Artefact {
    let mut entries = vec![Entry {
        id: "body".into(),
        entry: "body".into(),
        author: i.author.login.clone(),
        association: assoc(i.author.association),
        trust: i.author.association.trust(),
        text: format!("{}\n\n{}", i.title.body, i.body.body),
        truncated_from: i.body.truncated_from,
        state: None,
        path: None,
        line: None,
        commit: None,
        at: 0,
    }];
    entries.extend(i.comments.iter().map(entry_of));
    Artefact {
        repo: catalog_name.to_string(),
        kind: ArtefactKind::Issue,
        number: i.number,
        title: i.title.body.clone(),
        state: state_str(i.state),
        author: i.author.login.clone(),
        association: assoc(i.author.association),
        labels: i.labels.clone(),
        links: i.linked.clone(),
        branches: None,
        changed_files: Vec::new(),
        entries,
        updated_at: i.updated_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_work_items_share_a_deduplication_id() {
        let r = RepoName::new("github.com", "acme", "shop");
        let a = Work::Artefact {
            repo: r.clone(),
            kind: ArtefactKind::Issue,
            number: 3,
        };
        assert_eq!(a.dedup_id(), a.clone().dedup_id());
        let b = Work::Artefact {
            repo: r,
            kind: ArtefactKind::Issue,
            number: 4,
        };
        assert_ne!(a.dedup_id(), b.dedup_id());
        assert_eq!(work_subject(Priority::Backfill, &a), "cerag.work.p4.artefact");
    }

    #[test]
    fn backoff_doubles_to_a_minute() {
        assert_eq!(backoff(1), Duration::from_secs(1));
        assert_eq!(backoff(3), Duration::from_secs(4));
        assert_eq!(backoff(20), Duration::from_secs(60));
    }
}
