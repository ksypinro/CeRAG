//! The engine: the index, the repositories it may serve, scope resolution and freshness
//! (TOOL-006, TOOL-030 to TOOL-033, TOOL-041, INC-050, INC-051).
//!
//! The engine keeps no per-client state. Each call names its scope through arguments (`repo`, `ref`) or
//! falls back to the server's configured repository, and cross-call state travels in signed cursors.

use crate::cursor::CursorKey;
use crate::envelope::{ErrorCode, Freshness, LayerStatus, Layers, Scope, ServedBy, ToolError};
use crate::tokens::ModelFamily;
use crate::view::{Indexed, LiveTree, View};
use cerag_authz::{Pseudonymiser, ReadScope};
use cerag_catalog::{GenerationKind, GenerationRecord, Index, LayerState};
use cerag_git::Repo;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// A repository the engine may serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoTarget {
    /// Working-tree root.
    pub root: PathBuf,
    /// Catalogue name (`local:<absolute path>` unless configured).
    pub name: String,
}

impl RepoTarget {
    /// A local repository named `local:<absolute path>`.
    pub fn local(root: impl Into<PathBuf>) -> std::io::Result<Self> {
        let root = std::fs::canonicalize(root.into())?;
        Ok(Self {
            name: format!("local:{}", root.display()),
            root,
        })
    }
}

/// Freshness thresholds (INC-050). Defaults: lagging above 2 minutes, stale above 15 minutes or above
/// 20 commits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshnessPolicy {
    /// Lagging above this many seconds behind.
    pub lagging_secs: u64,
    /// Stale above this many seconds behind.
    pub stale_secs: u64,
    /// Stale above this many commits behind.
    pub stale_commits: u64,
}

impl Default for FreshnessPolicy {
    fn default() -> Self {
        Self {
            lagging_secs: 120,
            stale_secs: 900,
            stale_commits: 20,
        }
    }
}

/// Where time comes from. Fixed in tests, so results are byte-identical (TOOL-007).
#[derive(Debug, Clone, Copy)]
pub enum Clock {
    /// The system clock.
    System,
    /// A fixed Unix time.
    Fixed(u64),
}

impl Clock {
    /// Unix seconds.
    pub fn now(self) -> u64 {
        match self {
            Clock::System => cerag_catalog::catalog::now(),
            Clock::Fixed(t) => t,
        }
    }
}

/// Per-call context that is not a tool argument.
#[derive(Debug, Clone, Default)]
pub struct CallContext {
    /// Tokenizer family for estimates (TOOL-012).
    pub family: ModelFamily,
    /// Trace ID received from the caller (INC-095).
    pub trace_id: Option<String>,
    /// The repositories the caller may read (SEC-022). `All` in local mode.
    pub scope: ReadScope,
    /// Path-level audiences inside readable repositories (SEC-025): a repository listed here is
    /// served from its audience's index, never from the whole repository's.
    pub paths: cerag_authz::PathScope,
    /// The repository the connection selected (`/mcp?repo=…`), used when a call names none. Most
    /// tools take no `repo` argument, to keep the core profile small.
    pub repo: Option<String>,
}

/// The local gateway: no external provider is approved and every repository is `none`, so only
/// self-hosted models (the built-in embedder) can be called.
pub fn local_gateway() -> cerag_models::gateway::Gateway {
    cerag_models::gateway::Gateway::new(
        cerag_models::gateway::Register::default(),
        Arc::new(cerag_models::gateway::MemoryKeys::default()),
        Arc::new(|_: &cerag_models::gateway::Caller| cerag_core::config::ExternalProcessing::None),
    )
}

/// The engine.
pub struct Engine {
    /// The local index.
    pub index: Index,
    /// Signs and checks cursors.
    pub cursor_key: CursorKey,
    /// Time source.
    pub clock: Clock,
    /// Freshness thresholds.
    pub policy: FreshnessPolicy,
    /// Repositories this engine serves; the first is the default.
    pub repos: Vec<RepoTarget>,
    /// Always answer from a live scan of the working tree, ignoring the index (CLI `--worktree`).
    pub live_only: bool,
    /// Context expansion rules (BP-19); `None`: `CERAG_CONTEXT_RULES`, else the compiled-in file.
    pub context_rules: Option<Arc<cerag_context::Rules>>,
    /// Author pseudonymisation, when the tenant's policy asks for it (ING-047).
    pub authors: Option<Arc<Pseudonymiser>>,
    /// The model gateway queries are embedded and reranked through (BP-29, BP-30). By default it allows
    /// self-hosted models only.
    pub gateway: Arc<cerag_models::gateway::Gateway>,
    /// Configured embedding models; the built-in embedder needs none.
    pub embedders: Vec<Arc<dyn cerag_models::EmbeddingProvider>>,
    /// A reranker for Concept and Change routes (RET-042); none by default.
    pub reranker: Option<Arc<dyn cerag_models::Reranker>>,
    /// A chat model for the research-stage retrieval layers (BP-56): reasoning reranking, query
    /// decomposition and hypothetical code. None by default; each layer is also off by default.
    pub reasoner: Option<Arc<dyn cerag_models::ChatProvider>>,
    pub(crate) trace_ranker: Option<cerag_models::trace_ranker::TraceRanker>,
    /// Which vector store holds a generation's vectors.
    pub dense_backend: crate::dense::Backend,
    /// Retrieval layers that can be switched off or on for ablations (RET-040).
    pub layers: RetrievalLayers,
    /// Generated retrieval fields by repository name (BP-53, ING-093, ING-094): used only when their
    /// layer is on, and only where the cited code is unchanged (INC-096).
    pub derived: BTreeMap<String, Arc<cerag_derived::index::Retrieval>>,
    /// The opt-in capture shim (BP-33): records tool calls on repositories whose owner consented.
    pub capture: Option<crate::capture::Capture>,
    /// Where memory notes live (`$CERAG_HOME`, BP-34).
    pub notes_home: PathBuf,
    /// Which agent context files may load (SEC-012, CTX-074); the default loads none.
    pub context_files: crate::context_files::Policy,
    pub(crate) dense: crate::dense::DenseCache,
    open: Mutex<BTreeMap<PathBuf, Arc<Repo>>>,
    heads: Mutex<BTreeMap<PathBuf, (std::time::Instant, Option<String>)>>,
    shards: crate::view::ShardCache,
    graphs: crate::view::GraphCache,
    cochange: Mutex<Vec<(String, Arc<cerag_history::CoChange>)>>,
    /// Whether an audience may see a commit, by (audience key, commit) (SEC-025).
    visible_commits: Mutex<std::collections::HashMap<(String, String), bool>>,
    diffs: Mutex<Vec<(String, Arc<Vec<crate::envelope::Item>>)>>,
}

/// Retrieval layers behind the ablation gate (RET-040). The defaults are the shipped profile; the
/// gate's decision records (docs/eval/bp31/) say why each is on or off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetrievalLayers {
    /// Dense retrieval on Concept and Change routes (B3).
    pub dense: bool,
    /// Graph-aware expansion of the fused candidates by one hop (RET-043, B5).
    pub graph_expansion: bool,
    /// The issue-localisation route for long issue-shaped queries (RET-064).
    pub issue_route: bool,
    /// Goal-aware pruning of long reads (TOOL-065).
    pub pruning: bool,
    /// Dense retrieval and reranking on the issue route. Off: BP-32's gate found them better but over
    /// the cost budget per query (docs/eval/bp32/issue-route.md).
    pub issue_models: bool,
    /// Memory notes in context packs (CTX-073): off until the repository's ablation decides (EVAL-082).
    pub memory_notes: bool,
    /// Generated chunk descriptions as a retrieval field on Concept and Change routes (ING-094): off
    /// until its ablation passes (docs/eval/bp53/).
    pub descriptions: bool,
    /// Generated file summaries as a file-level retrieval field (ING-093): off until its ablation
    /// passes (docs/eval/bp53/).
    pub summaries: bool,
    /// Weight of the `symbol` path in reciprocal-rank fusion (1: plain RRF). 2 since BP-33: a symbol the
    /// query names exactly was drowned by ranked paths agreeing on weaker files; shadow replay recall@10
    /// rose from 0.506 to 0.535 (pytest) and 0.399 to 0.451 (pylint), both held out
    /// (docs/eval/bp33/gate.md).
    pub symbol_weight: f64,
    /// Reasoning-aware listwise reranking with [`Engine::reasoner`] (RET-065, BP-56). `Always` by
    /// default, so it runs on Concept, Change and Issue routes whenever a reasoner is attached, as the
    /// cross-encoder does when a reranker is: the gate enabled it (issues MRR@10 0.299 to 0.505, crates
    /// 0.294 to 0.470), adding 1.7 s p50 per search. Nothing attaches a reasoner by default
    /// (docs/eval/bp56/reasoning.md).
    pub reasoning_rerank: Trigger,
    /// Query decomposition of Change and Issue queries with [`Engine::reasoner`] (RET-068, BP-56): off,
    /// inconclusive and slightly negative in its trial.
    pub decompose: bool,
    /// Model-written hypothetical code as an extra query on Change and Issue routes (RET-068, BP-56):
    /// off, inconclusive and slightly negative in its trial.
    pub hypothetical: bool,
}

/// When a model-driven layer runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Trigger {
    /// Never.
    #[default]
    Off,
    /// For multi-hop and "why" queries, and on Change and Issue routes (RET-065).
    Auto,
    /// On every Concept, Change and Issue query: the configuration BP-56 measured, and the default.
    Always,
}

impl Default for RetrievalLayers {
    fn default() -> Self {
        Self {
            dense: true,
            graph_expansion: false,
            issue_route: true,
            pruning: false,
            issue_models: false,
            symbol_weight: 2.0,
            memory_notes: false,
            descriptions: false,
            summaries: false,
            reasoning_rerank: Trigger::Always,
            decompose: false,
            hypothetical: false,
        }
    }
}

/// `history diff` answers kept, most recent first. Keys include the commit, so a new HEAD misses.
const DIFF_CACHE: usize = 32;

/// Commits mined for co-change, newest first from the scope's commit (GRA-063).
pub const COCHANGE_COMMITS: usize = 2_000;

/// How long a read of `HEAD` is reused. Far below the lagging threshold, so freshness is unaffected,
/// and it keeps a `git` process off the path of most calls.
const HEAD_TTL: std::time::Duration = std::time::Duration::from_secs(1);

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine").field("repos", &self.repos).finish()
    }
}

/// A resolved scope: what to read and the header that describes it.
pub struct Resolved<'a> {
    /// What to read.
    pub view: View<'a>,
    /// The scope header.
    pub scope: Scope,
    /// Notes about the scope (degradation, freshness).
    pub notes: Vec<String>,
}

fn layer(g: &GenerationRecord, name: &str) -> LayerStatus {
    match g.layers.get(name) {
        Some(LayerState::Ready) => LayerStatus::Ready,
        Some(LayerState::Pending) => LayerStatus::Pending,
        _ => LayerStatus::Absent,
    }
}

impl Engine {
    /// An engine over `index` serving `repos` (the first is the default).
    pub fn new(index: Index, cursor_key: CursorKey, repos: Vec<RepoTarget>) -> Self {
        let mut e = Self {
            index,
            cursor_key,
            clock: Clock::System,
            policy: FreshnessPolicy::default(),
            repos,
            live_only: false,
            context_rules: None,
            authors: None,
            gateway: Arc::new(local_gateway()),
            embedders: Vec::new(),
            // `CERAG_RERANKER=local` turns on the built-in reranker (a lexical-overlap stand-in for a
            // cross-encoder, for testing the stage; BP-31 qualifies a real one).
            reranker: (std::env::var("CERAG_RERANKER").as_deref() == Ok("local")).then(|| {
                Arc::new(cerag_models::adapters::local::HashEmbedder::new(256))
                    as Arc<dyn cerag_models::Reranker>
            }),
            reasoner: None,
            trace_ranker: std::env::var_os("CERAG_RANKER_DIR")
                .and_then(|root| cerag_models::trace_ranker::TraceRanker::active(&PathBuf::from(root))),
            dense_backend: crate::dense::Backend::Auto,
            layers: RetrievalLayers::default(),
            derived: BTreeMap::new(),
            capture: Some(crate::capture::Capture::from_env()),
            context_files: crate::context_files::Policy::from_home(
                &std::env::var_os("CERAG_HOME")
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cerag")))
                    .unwrap_or_else(|| PathBuf::from(".cerag")),
            ),
            notes_home: std::env::var_os("CERAG_HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cerag")))
                .unwrap_or_else(|| PathBuf::from(".cerag")),
            dense: Default::default(),
            open: Mutex::new(BTreeMap::new()),
            heads: Mutex::new(BTreeMap::new()),
            shards: Default::default(),
            graphs: Default::default(),
            cochange: Mutex::new(Vec::new()),
            visible_commits: Mutex::new(std::collections::HashMap::new()),
            diffs: Mutex::new(Vec::new()),
        };
        // `CERAG_DERIVED=descriptions[,summaries]` turns on generated retrieval fields (BP-53) and loads
        // each repository's generated layer, if one was written. Off by default.
        if let Ok(fields) = std::env::var("CERAG_DERIVED") {
            let on = |f: &str| fields.split(',').any(|x| x.trim() == f);
            e.layers.descriptions = on("descriptions");
            e.layers.summaries = on("summaries");
            if e.layers.descriptions || e.layers.summaries {
                e.load_derived();
            }
        }
        e
    }

    /// Load each served repository's generated layer from `$CERAG_HOME/derived` (BP-53). Stale
    /// artefacts are skipped per hit at query time, where the file's current blob is known.
    pub fn load_derived(&mut self) {
        for t in &self.repos {
            if let Some(store) = cerag_derived::Store::existing(&self.notes_home, &t.name) {
                let artefacts = store.load_unchecked();
                self.derived.insert(
                    t.name.clone(),
                    Arc::new(cerag_derived::index::Retrieval::build(&artefacts)),
                );
            }
        }
    }

    /// Drops decoded shards and open repositories. They are rebuilt on demand; the daemon calls this
    /// when it is over its memory cap (BP-12, NFR-004).
    pub fn clear_caches(&self) {
        self.dense.clear();
        self.shards.clear();
        self.graphs.clear();
        self.cochange.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.diffs.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.open.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.heads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// The repository a call names (or its connection selected): by catalogue name or root path, or the
    /// first one the caller's scope allows.
    ///
    /// Only repositories in `scope` are considered (SEC-022): naming one outside it gives the same
    /// answer as naming one this server does not serve, and the accepted names list only readable
    /// ones, so the existence of an unreadable repository is not revealed.
    pub fn target(&self, ctx: &CallContext, repo: Option<&str>) -> Result<&RepoTarget, ToolError> {
        let scope = &ctx.scope;
        let repo = repo.filter(|r| !r.is_empty()).or(ctx.repo.as_deref());
        let readable: Vec<&RepoTarget> = self.repos.iter().filter(|r| scope.allows(&r.name)).collect();
        let accepted: Vec<&str> = readable.iter().map(|r| r.name.as_str()).collect();
        match repo {
            None | Some("") => readable.first().copied().ok_or_else(|| {
                ToolError::new(
                    ErrorCode::Unavailable,
                    if self.repos.is_empty() || matches!(scope, ReadScope::All) {
                        "this server is configured with no repository"
                    } else {
                        "this server serves no repository you can read"
                    },
                )
            }),
            Some(r) => readable
                .iter()
                .copied()
                .find(|t| {
                    t.name == r
                        || t.root.as_os_str() == r
                        || (matches!(scope, ReadScope::All)
                            && std::fs::canonicalize(r).is_ok_and(|p| p == t.root))
                })
                .ok_or_else(|| {
                    ToolError::param(
                        "repo",
                        "this server does not serve that repository; omit `repo` for the default",
                        &accepted,
                    )
                }),
        }
    }

    /// Whether a caller held to `gate` may see `commit` at all (SEC-025): only when every path it changed
    /// (renames' old paths included) is readable. Merge commits list no paths and are withheld, as is
    /// any commit Git cannot describe: its message could name or quote what the caller may not read.
    pub fn commit_visible(&self, repo: &Repo, gate: &cerag_authz::Audience, commit: &str) -> bool {
        let key = (gate.key.clone(), commit.to_string());
        if let Some(v) = self
            .visible_commits
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
        {
            return *v;
        }
        let v = match repo.changes(commit, None, 1) {
            Ok(c) => c.first().is_some_and(|c| {
                c.id == commit
                    && c.parents.len() <= 1
                    && c.files
                        .iter()
                        .all(|f| gate.allows(&f.path) && f.old_path.as_deref().is_none_or(|p| gate.allows(p)))
            }),
            Err(_) => false,
        };
        let mut m = self.visible_commits.lock().unwrap_or_else(|e| e.into_inner());
        if m.len() > 200_000 {
            m.clear();
        }
        m.insert(key, v);
        v
    }

    /// Co-change mined from the newest [`COCHANGE_COMMITS`] commits up to `commit`. Kept for the two
    /// most recent commits, so repeated calls at one HEAD read history once.
    pub fn cochange(&self, repo: &Repo, commit: &str) -> Result<Arc<cerag_history::CoChange>, String> {
        {
            let mut c = self.cochange.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = c.iter().position(|(k, _)| k == commit) {
                let hit = c.remove(pos);
                let v = hit.1.clone();
                c.insert(0, hit);
                return Ok(v);
            }
        }
        let commits = repo
            .changes(commit, None, COCHANGE_COMMITS)
            .map_err(|e| e.message.clone())?;
        let mined = Arc::new(cerag_history::CoChange::mine(
            &commits,
            cerag_history::cochange::DEFAULT_BULK,
        ));
        let mut c = self.cochange.lock().unwrap_or_else(|e| e.into_inner());
        c.insert(0, (commit.to_string(), mined.clone()));
        c.truncate(2);
        Ok(mined)
    }

    /// A `history diff` answer for `key`, computed by `f` on a miss.
    pub(crate) fn diff_cached(
        &self,
        key: String,
        f: impl FnOnce() -> Result<Vec<crate::envelope::Item>, ToolError>,
    ) -> Result<Arc<Vec<crate::envelope::Item>>, ToolError> {
        {
            let mut c = self.diffs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = c.iter().position(|(k, _)| *k == key) {
                let hit = c.remove(pos);
                let v = hit.1.clone();
                c.insert(0, hit);
                return Ok(v);
            }
        }
        let v = Arc::new(f()?);
        let mut c = self.diffs.lock().unwrap_or_else(|e| e.into_inner());
        c.insert(0, (key, v.clone()));
        c.truncate(DIFF_CACHE);
        Ok(v)
    }

    /// The opened Git repository at a root, cached.
    pub fn git(&self, root: &std::path::Path) -> Option<Arc<Repo>> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = open.get(root) {
            return Some(r.clone());
        }
        let r = Arc::new(Repo::open(root).ok()?);
        open.insert(root.to_path_buf(), r.clone());
        Some(r)
    }

    /// The commit `HEAD` points at, read at most once per [`HEAD_TTL`].
    /// A ref the catalog does not publish by name, matched by commit: a commit ID, full or abbreviated as
    /// citations show it (`@d648e30`), or a branch, resolved with Git and served by a published generation
    /// of that commit, HEAD's first. Agents copy the commit from citations (BP-58).
    fn by_commit(
        &self,
        repo: &str,
        git: Option<&Repo>,
        r: &str,
    ) -> Result<Option<cerag_catalog::RefState>, ToolError> {
        let Some(commit) = git.and_then(|g| g.resolve(r).ok()) else {
            return Ok(None);
        };
        let mut refs = self.index.catalog.refs(repo).map_err(ToolError::internal)?;
        refs.sort_by_key(|(name, _)| name != "HEAD");
        for (_, state) in refs {
            let record = self
                .index
                .catalog
                .generation(&state.generation)
                .map_err(ToolError::internal)?;
            if record.is_some_and(|g| g.commit == commit) {
                return Ok(Some(state));
            }
        }
        Ok(None)
    }

    fn head(&self, root: &std::path::Path, git: Option<&Repo>) -> Option<String> {
        let git = git?;
        let mut heads = self.heads.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((at, h)) = heads.get(root)
            && at.elapsed() < HEAD_TTL
        {
            return h.clone();
        }
        let h = cerag_git::worktree::head(git);
        heads.insert(root.to_path_buf(), (std::time::Instant::now(), h.clone()));
        h
    }

    /// Resolves the scope of a call (TOOL-006, TOOL-030, TOOL-031).
    ///
    /// Without `ref_name`: the working-tree overlay if one exists, else `HEAD`'s generation, else a live
    /// scan of the working tree. With `ref_name`: that ref, or an error.
    pub fn resolve(
        &self,
        ctx: &CallContext,
        repo: Option<&str>,
        ref_name: Option<&str>,
        require_fresh: bool,
    ) -> Result<Resolved<'_>, ToolError> {
        let target = self.target(ctx, repo)?;
        // Path-level permissions (SEC-025): the caller's audience index at HEAD, or nothing. Never a
        // live scan, an overlay or another ref: those are built from every path.
        let gate = ctx.paths.get(&target.name).cloned();
        if gate.is_some() {
            if ref_name.is_some_and(|r| !r.is_empty() && r != "HEAD") {
                return Err(ToolError::param(
                    "ref",
                    "only HEAD is served in this repository; omit `ref`",
                    &["HEAD"],
                ));
            }
            if self.live_only {
                return Err(ToolError::new(
                    ErrorCode::Unavailable,
                    "this repository is not indexed for the paths you may read",
                ));
            }
        }
        let git = self.git(&target.root);
        let head = self.head(&target.root, git.as_deref());
        if self.live_only {
            return self.live(target, git, head);
        }
        let resolve = |r: &str| {
            self.index
                .catalog
                .resolve(&target.name, r)
                .map_err(ToolError::internal)
        };
        if let Some(a) = &gate {
            let Some(state) = resolve(&a.ref_name())? else {
                return Err(ToolError::new(
                    ErrorCode::Unavailable,
                    "the index of the paths you may read in this repository is not built yet; try again shortly",
                ));
            };
            return self.indexed(target, git, head, state, Some(a.clone()), require_fresh);
        }
        let state = match ref_name {
            Some(r) if !r.is_empty() => Some(match resolve(r)? {
                Some(s) => s,
                None => self.by_commit(&target.name, git.as_deref(), r)?.ok_or_else(|| {
                    ToolError::param(
                        "ref",
                        "this repository has no generation for that ref; omit `ref` to use the working tree or HEAD",
                        &["HEAD", "worktree/default"],
                    )
                })?,
            }),
            _ => match resolve(&cerag_catalog::overlay_ref("default"))? {
                Some(s) => Some(s),
                None => resolve("HEAD")?,
            },
        };
        let Some(state) = state else {
            return self.live(target, git, head);
        };
        self.indexed(target, git, head, state, None, require_fresh)
    }

    /// Serves the generation at `state`, held to `gate` when the caller has path-level rules.
    fn indexed(
        &self,
        target: &RepoTarget,
        git: Option<Arc<Repo>>,
        head: Option<String>,
        state: cerag_catalog::RefState,
        gate: Option<cerag_authz::Audience>,
        require_fresh: bool,
    ) -> Result<Resolved<'_>, ToolError> {
        let g = self
            .index
            .catalog
            .generation(&state.generation)
            .map_err(ToolError::internal)?
            .ok_or_else(|| ToolError::internal(format!("generation {} is missing", state.generation)))?;
        let Some(git) = git else {
            return Err(ToolError::new(
                ErrorCode::Unavailable,
                "the repository directory is not readable as a Git repository",
            ));
        };
        let mut notes = Vec::new();
        let (freshness, lag_commits, lag_seconds) = self.freshness(&git, &g, head.as_deref());
        match freshness {
            Freshness::Fresh => {}
            Freshness::Lagging => notes.push(format!(
                "the index is behind HEAD by {} commits; results may miss recent changes (run `cerag index` or `cerag watch`)",
                lag_commits.unwrap_or(0)
            )),
            Freshness::Stale => notes.push(format!(
                "warning: the index is stale, behind HEAD by {} commits; run `cerag index` or `cerag watch`",
                lag_commits.unwrap_or(0)
            )),
        }
        if gate.is_some() {
            notes.push(
                "answered from the index of the paths you may read in this repository; history, issues and CI data are held to them too".into(),
            );
        }
        let overlay = g.kind == GenerationKind::Overlay;
        if overlay {
            let age = self.clock.now().saturating_sub(g.created_at_unix);
            notes.push(format!(
                "answered from the working-tree overlay, updated {age} s ago; later edits appear once `cerag watch` or the daemon updates it"
            ));
        }
        let scope = Scope {
            repo: target.name.clone(),
            commit: Some(g.commit.clone()),
            generation: Some(g.id.clone()),
            base: g.base.clone(),
            overlay: overlay.then(|| "default".to_string()),
            served_by: if overlay {
                ServedBy::Overlay
            } else {
                ServedBy::Generation
            },
            freshness,
            lag_commits,
            lag_seconds,
            layers: Layers {
                lexical: layer(&g, "lexical"),
                graph: layer(&g, "link"),
                vector: layer(&g, "vector"),
                precise: layer(&g, "precise"),
            },
        };
        if require_fresh && freshness != Freshness::Fresh {
            return Err(ToolError::new(
                ErrorCode::NotFresh,
                "the index is not fresh and `require_fresh` was set; run `cerag index`, or call again without `require_fresh`",
            )
            .with_scope(scope));
        }
        Ok(Resolved {
            view: View::Indexed(Box::new(Indexed {
                index: &self.index,
                cache: &self.shards,
                graphs: &self.graphs,
                repo: git,
                generation: g,
                gate,
            })),
            scope,
            notes,
        })
    }

    fn live(
        &self,
        target: &RepoTarget,
        git: Option<Arc<Repo>>,
        head: Option<String>,
    ) -> Result<Resolved<'_>, ToolError> {
        let tree = LiveTree::scan(&target.root).map_err(|e| ToolError::new(ErrorCode::Unavailable, e))?;
        let mut notes = vec![
            "nothing is indexed for this repository: answered by a live scan of the working tree (run `cerag index` for faster and complete results)".to_string(),
        ];
        if tree.truncated {
            notes.push(format!(
                "the live scan stopped at {} files; results cover only those",
                crate::view::LIVE_MAX_FILES
            ));
        }
        Ok(Resolved {
            scope: Scope {
                repo: target.name.clone(),
                commit: head,
                generation: None,
                base: None,
                overlay: None,
                served_by: ServedBy::LiveScan,
                freshness: Freshness::Fresh,
                lag_commits: Some(0),
                lag_seconds: Some(0),
                layers: Layers {
                    lexical: LayerStatus::Ready,
                    graph: LayerStatus::Absent,
                    vector: LayerStatus::Absent,
                    precise: LayerStatus::Absent,
                },
            },
            view: View::Live {
                tree: Box::new(tree),
                repo: git,
                root: target.root.clone(),
            },
            notes,
        })
    }

    /// Freshness of a generation against the current head (INC-050). Lag in seconds is measured from
    /// the oldest commit the index is missing.
    fn freshness(
        &self,
        git: &Repo,
        g: &GenerationRecord,
        head: Option<&str>,
    ) -> (Freshness, Option<u64>, Option<u64>) {
        let Some(head) = head else {
            return (Freshness::Fresh, Some(0), Some(0));
        };
        if head == g.commit {
            return (Freshness::Fresh, Some(0), Some(0));
        }
        let max = self.policy.stale_commits as usize + 1;
        let ahead = git.commits_between(&g.commit, head, max).unwrap_or_default();
        if ahead.is_empty() {
            // HEAD moved to a commit that does not descend from the indexed one (a checkout): the
            // index describes other content.
            let behind = git
                .commits_between(head, &g.commit, max)
                .unwrap_or_default()
                .len() as u64;
            let f = if behind > self.policy.stale_commits {
                Freshness::Stale
            } else {
                Freshness::Lagging
            };
            return (f, Some(behind.max(1)), None);
        }
        let n = ahead.len() as u64;
        let oldest = ahead.last().map(|(_, t)| *t).unwrap_or(0);
        let secs = self.clock.now().saturating_sub(oldest.max(0) as u64);
        let f = if n > self.policy.stale_commits || secs > self.policy.stale_secs {
            Freshness::Stale
        } else if secs > self.policy.lagging_secs {
            Freshness::Lagging
        } else {
            Freshness::Fresh
        };
        (f, Some(n), Some(secs))
    }
}
