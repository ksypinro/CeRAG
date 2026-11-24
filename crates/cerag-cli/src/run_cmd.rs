//! Local run entry points for the two managed drivers.

use cerag_agent::blueprint::{Action, Blueprint, FIX_DEFECT, GENERAL_CHANGE};
use cerag_agent::budget::{self, Dimension, Progress, Repair, Usage};
use cerag_agent::ci::{self, ResultEvent};
use cerag_agent::dispatch;
use cerag_agent::record::{AcceptanceStatus, Entry, Journal, Manifest};
use cerag_agent::run::{Candidate, Event, Mode, State, Stop};
use cerag_buildenv::synth::{Chat, Recorded};
use cerag_core::budget::Autonomy;
use cerag_git::Repo;
use cerag_policy::capabilities::{Capabilities, Grant, Scope, Tool};
use cerag_verify::runner::{Output, Runner, SandboxRunner, StaticRunner};
use cerag_write::Session;
use cerag_write::workspace::Meta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

mod verification;
use verification::{dynamic_build, execution_available, verify};

const USAGE: &str = "usage: cerag run start ID CONFIG.json | status ID | cancel ID | resume ID | drive ID REPLIES.json | call ID TOOL JSON | ci-result ID FILE | replay ID";
const MAX_EXCHANGE: usize = 256 << 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    task: String,
    requester: String,
    repository: PathBuf,
    target: String,
    mode: Mode,
    #[serde(default)]
    generation: Option<String>,
    #[serde(default)]
    defect: bool,
    #[serde(default)]
    blueprint_file: Option<PathBuf>,
    #[serde(default)]
    require_approval: bool,
    #[serde(default)]
    ci: bool,
    #[serde(default)]
    allow_draft: bool,
    #[serde(default)]
    acceptance: Vec<cerag_agent::record::Criterion>,
    #[serde(default)]
    conventions: cerag_tools::context_files::Policy,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    limits: Usage,
    defect: bool,
    require_approval: bool,
    ci: bool,
    allow_draft: bool,
    conventions: cerag_tools::context_files::Policy,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    paths: Vec<String>,
    #[serde(default)]
    justification: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    summary: String,
    #[serde(default)]
    claims: Vec<Claim>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Claim {
    gate: String,
    passed: bool,
}

#[derive(Serialize, Deserialize)]
struct LoopEvidence {
    progress: Progress,
    stage: String,
    target: Option<String>,
    change_required: bool,
    attempts: std::collections::BTreeMap<String, u32>,
}

fn string_error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn archive(value: &Value) -> Result<String, String> {
    let text = serde_json::to_string(value).map_err(string_error)?;
    if text.len() > MAX_EXCHANGE {
        return Err("exchange exceeds the managed record limit".into());
    }
    Ok(cerag_sandbox::output::redact(&text))
}

fn data<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(string_error)
}

fn input<T: for<'de> Deserialize<'de>>(path: &str) -> Result<T, String> {
    serde_json::from_slice(&std::fs::read(path).map_err(string_error)?).map_err(string_error)
}

fn dir(id: &str) -> Result<PathBuf, String> {
    if id.is_empty() || id.len() > 96 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err("invalid run ID".into());
    }
    Ok(cerag_daemon::paths::home().join("runs").join(id))
}

fn open(id: &str) -> Result<Journal, String> {
    Journal::open(&dir(id)?).map_err(string_error)
}

fn cfg(log: &Journal) -> Result<Config, String> {
    data(log.manifest().configuration.clone())
}

fn blueprint(defect: bool) -> &'static str {
    if defect { FIX_DEFECT } else { GENERAL_CHANGE }
}

fn active_blueprint(log: &Journal) -> Result<Blueprint, String> {
    let yaml = document(log, "blueprint")?;
    let yaml = yaml.as_str().ok_or("missing blueprint text")?;
    if log.manifest().blueprint_hash != blake3::hash(yaml.as_bytes()).to_hex().as_str() {
        return Err("blueprint digest differs from run intake".into());
    }
    Blueprint::parse(yaml)
}

fn start(id: &str, request: Start) -> Result<Value, String> {
    let path = dir(id)?;
    let repository = request.repository.canonicalize().map_err(string_error)?;
    let repo = Repo::open(&repository).map_err(string_error)?;
    let base = repo.resolve(&request.target).map_err(string_error)?;
    let yaml = if let Some(file) = request.blueprint_file {
        std::fs::read_to_string(file).map_err(string_error)?
    } else {
        blueprint(request.defect).to_owned()
    };
    if yaml.len() > MAX_EXCHANGE {
        return Err("blueprint exceeds the local size limit".into());
    }
    let compiled = Blueprint::parse(&yaml)?;
    if (compiled.blueprint == "fix-defect") != request.defect {
        return Err("blueprint does not match the requested task type".into());
    }
    let config = Config {
        limits: budget::offline_limits(),
        defect: request.defect,
        require_approval: request.require_approval,
        ci: request.ci,
        allow_draft: request.allow_draft,
        conventions: request.conventions,
    };
    let mut log = Journal::create(
        path.parent().ok_or("missing run root")?,
        Manifest {
            id: id.into(),
            mode: request.mode,
            task: cerag_sandbox::output::redact(&request.task),
            requester: request.requester,
            repository,
            scope: "local".into(),
            target: request.target,
            base,
            generation: request.generation,
            models: match request.mode {
                Mode::Reference => vec!["recorded".into()],
                Mode::External => vec!["external:unobserved".into()],
            },
            blueprint_hash: blake3::hash(yaml.as_bytes()).to_hex().to_string(),
            configuration: serde_json::to_value(config).map_err(string_error)?,
            acceptance: request.acceptance,
        },
    )
    .map_err(string_error)?;
    let blueprint = artifact(&log, "blueprint", &json!(yaml))?;
    log.commit(vec![
        blueprint,
        transition(Event::BeginPlan, "base and blueprint pinned at intake"),
    ])
    .map_err(string_error)?;
    status(&log)
}

fn status(log: &Journal) -> Result<Value, String> {
    let mut acceptance = log
        .manifest()
        .acceptance
        .iter()
        .map(|item| (item.id.as_str(), (&item.text, AcceptanceStatus::Pending)))
        .collect::<std::collections::BTreeMap<_, _>>();
    for entry in log.entries() {
        if let Entry::Acceptance { id, status } = entry
            && let Some((_, prior)) = acceptance.get_mut(id.as_str())
        {
            *prior = *status;
        }
    }
    let workspace = checkpoint(log).map(|(workspace, _)| workspace);
    let mut progress = Vec::new();
    for entry in log.entries() {
        if let Entry::Transition { event, reason } = entry {
            progress.push(json!({"event": event, "reason": reason}));
        }
    }
    let failure_evidence = log
        .run()
        .failure()
        .and_then(|id| {
            log.entries()
                .iter()
                .rev()
                .find_map(|entry| match entry {
                    Entry::Artifact { content, .. } if content.digest() == id => Some(content),
                    _ => None,
                })
                .and_then(|blob| log.load(blob).ok())
        })
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
    Ok(
        json!({"id":log.manifest().id,"run":log.run(),"acceptance":acceptance,"workspace":workspace,"failure_evidence":failure_evidence,
        "usage":budget::usage(log)?, "warnings":budget::warnings(log)?, "progress":progress}),
    )
}

fn document(log: &Journal, kind: &str) -> Result<Value, String> {
    let content = log
        .entries()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Artifact { kind: k, content } if k == kind => Some(content),
            _ => None,
        })
        .ok_or_else(|| format!("missing {kind}"))?;
    serde_json::from_slice(&log.load(content).map_err(string_error)?).map_err(string_error)
}

fn artifact(log: &Journal, kind: &str, payload: &Value) -> Result<Entry, String> {
    let value = serde_json::to_vec(payload).map_err(string_error)?;
    Ok(Entry::Artifact {
        kind: kind.into(),
        content: log.store(&value).map_err(string_error)?,
    })
}

fn transition(event: Event, reason: impl Into<String>) -> Entry {
    Entry::Transition {
        event,
        reason: reason.into(),
    }
}

fn checkpoint(log: &Journal) -> Option<(&str, &cerag_agent::record::Blob)> {
    log.entries().iter().rev().find_map(|entry| match entry {
        Entry::Checkpoint { workspace, patch, .. } => Some((workspace.as_str(), patch)),
        _ => None,
    })
}

fn workspace_id(log: &Journal) -> String {
    let hash = blake3::hash(log.dir().as_os_str().as_encoded_bytes()).to_hex();
    format!("ws-{}", &hash[..12])
}

struct GuardedRunner {
    inner: SandboxRunner,
    dir: PathBuf,
    start: Instant,
    wall_ms: u64,
    sandbox_ms: u64,
    spent: Arc<AtomicU64>,
}

impl Runner for GuardedRunner {
    fn check_active(&self) -> Result<(), String> {
        if Journal::cancel_requested(&self.dir) {
            return Err("run cancelled".into());
        }
        if milliseconds(self.start.elapsed()) >= self.wall_ms {
            return Err("wall time exhausted".into());
        }
        Ok(())
    }

    fn run(&mut self, tree: &Path, script: &str) -> Result<Output, String> {
        self.check_active()?;
        let remaining_sandbox = self.sandbox_ms.saturating_sub(self.spent.load(Ordering::Relaxed));
        let remaining_wall = self.wall_ms.saturating_sub(milliseconds(self.start.elapsed()));
        let allowance = remaining_sandbox.min(remaining_wall);
        if allowance == 0 {
            return Err("sandbox time exhausted".into());
        }
        let began = Instant::now();
        let result = self
            .inner
            .run_controlled(tree, script, Duration::from_millis(allowance), &|| {
                Journal::cancel_requested(&self.dir)
            });
        let elapsed = milliseconds(began.elapsed()).min(remaining_sandbox);
        self.spent.fetch_add(elapsed, Ordering::Relaxed);
        result
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
}

fn unix_ms() -> Result<u64, String> {
    Ok(milliseconds(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(string_error)?,
    ))
}

fn milliseconds(duration: Duration) -> u64 {
    duration.as_millis().try_into().unwrap_or(u64::MAX)
}

fn session(log: &Journal, runner: Box<dyn Runner + Send>) -> Session {
    Session::new(&log.dir().join("private"), &log.manifest().repository, runner)
}

fn workspace(log: &Journal, session: &Session) -> Result<Meta, String> {
    let (id, _) = checkpoint(log).ok_or("workspace has not been prepared")?;
    let mut meta = session.workspaces.get(id)?;
    if meta.base != log.manifest().base || meta.repo != log.manifest().repository {
        return Err("persisted workspace identity changed".into());
    }
    meta.base = log.run().base().into();
    Ok(meta)
}

fn restore(log: &Journal) -> Result<(), String> {
    if let Some((_, patch)) = checkpoint(log) {
        let writer = session(log, Box::new(StaticRunner));
        let meta = workspace(log, &writer)?;
        log.load(patch).map_err(string_error)?;
        writer
            .workspaces
            .restore_checkpoint(&meta, Some(&log.dir().join("blobs").join(patch.digest())))?;
    }
    Ok(())
}

fn record_checkpoint(log: &Journal, meta: &Meta, patch: &str) -> Result<Entry, String> {
    let repo = Repo::open(&meta.dir).map_err(string_error)?;
    let label = format!("{}-{}", meta.id, log.next_sequence());
    let commit = cerag_git::worktree::snapshot(&repo, &label, "CERAG run checkpoint")
        .map_err(string_error)?
        .commit;
    Ok(Entry::Checkpoint {
        workspace: meta.id.clone(),
        commit: Some(commit),
        patch: log.store(patch.as_bytes()).map_err(string_error)?,
    })
}

fn caps(log: &Journal) -> Result<Capabilities, String> {
    let task = Grant {
        tools: active_blueprint(log)?.tools(),
        autonomy: Autonomy::A2,
    };
    let policy = Grant {
        tools: [
            Tool::Workspace,
            Tool::Open,
            Tool::Edit,
            Tool::Check,
            Tool::RequestProposal,
        ]
        .into(),
        autonomy: Autonomy::A2,
    };
    Ok(Capabilities::root(
        Scope {
            tenant: log.manifest().scope.clone(),
            repository: log.manifest().repository.to_string_lossy().into(),
            reference: log.run().base().to_owned(),
            workspace: workspace_id(log),
        },
        &task,
        &policy,
    ))
}

fn latest_intent(log: &Journal) -> Option<(u64, &str)> {
    log.entries()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Intent { id, operation, .. } => Some(Some((*id, operation.as_str()))),
            Entry::Completion { .. } => Some(None),
            _ => None,
        })
        .flatten()
}

fn recover(log: &mut Journal, config: &Config) -> Result<(), String> {
    if let Some((id, operation)) = latest_intent(log) {
        if matches!(operation, "edit" | "format" | "rebase") {
            restore(log)?;
        }
        let result = log.store(b"{\"interrupted\":true}").map_err(string_error)?;
        log.commit(vec![Entry::Completion { id, result }])
            .map_err(string_error)?;
    }
    budget::recover(log, &config.limits)
}

struct Effect {
    value: Value,
    events: Vec<Entry>,
}

impl Effect {
    fn value(value: Value) -> Self {
        Self {
            value,
            events: Vec::new(),
        }
    }
}

fn run_effect(
    log: &mut Journal,
    name: &str,
    args: &Value,
    mut estimate: Usage,
    sandbox: bool,
    action: impl FnOnce(&Journal, &mut Session) -> Result<Effect, String>,
) -> Result<Value, String> {
    let configuration = cfg(log)?;
    recover(log, &configuration)?;
    let limits = &configuration.limits;
    let remaining = budget::remaining(log, limits)?;
    estimate.insert(Dimension::Steps, 1);
    estimate.insert(Dimension::WallMs, remaining[&Dimension::WallMs].clamp(1, 900_000));
    if sandbox {
        estimate.insert(Dimension::SandboxMs, remaining[&Dimension::SandboxMs].max(1));
    }
    if estimate.contains_key(&Dimension::ToolCalls) {
        // Measure the serialized response conservatively by bytes. Cap the visible response below.
        estimate.insert(
            Dimension::RetrievedTokens,
            remaining[&Dimension::RetrievedTokens].clamp(1, MAX_EXCHANGE as u64),
        );
    }
    let archived = archive(args)?;
    budget::reserve(log, limits, estimate, |log, reserved| {
        let started = Instant::now();
        let spent = Arc::new(AtomicU64::new(0));
        let result = (|| {
            let arguments = log.store(archived.as_bytes()).map_err(string_error)?;
            let id = log.next_sequence();
            log.commit(vec![Entry::Intent {
                id,
                operation: name.into(),
                request_hash: cerag_telemetry::recorder::request_hash(name, &json!(archived)),
                arguments,
            }])
            .map_err(string_error)?;
            let runner: Box<dyn Runner + Send> = if sandbox && !Journal::cancel_requested(log.dir()) {
                Box::new(GuardedRunner {
                    inner: crate::verify_cmd::runner()?,
                    dir: log.dir().into(),
                    start: started,
                    wall_ms: reserved[&Dimension::WallMs],
                    sandbox_ms: reserved[&Dimension::SandboxMs],
                    spent: Arc::clone(&spent),
                })
            } else {
                Box::new(StaticRunner)
            };
            let mut writer = session(log, runner);
            let acted = action(log, &mut writer);
            let (value, mut events) = match acted {
                Ok(effect) => (Ok(effect.value), effect.events),
                Err(error) => (Err(error), Vec::new()),
            };
            if value.is_err() && matches!(name, "edit" | "format" | "rebase") {
                restore(log)?;
            }
            let mut stored = archive(&match &value {
                Ok(value) => json!({"value":value}),
                Err(error) => json!({"error":error}),
            })
            .unwrap_or_else(|_| "{\"error\":\"exchange exceeds record limit\"}".into());
            if reserved
                .get(&Dimension::RetrievedTokens)
                .is_some_and(|n| stored.len() as u64 > *n)
            {
                stored = "{\"error\":\"response exceeded remaining retrieval budget\"}".into();
                events.push(Entry::Completion {
                    id,
                    result: log.store(stored.as_bytes()).map_err(string_error)?,
                });
                return Ok((
                    Err("response exceeds remaining retrieval budget".into()),
                    events,
                    stored.len() as u64,
                ));
            }
            events.push(Entry::Completion {
                id,
                result: log.store(stored.as_bytes()).map_err(string_error)?,
            });
            Ok((value, events, stored.len() as u64))
        })();
        let (result, events, returned) = result.unwrap_or_else(|e: String| (Err(e), Vec::new(), 0));
        let mut used = reserved.clone();
        used.insert(
            Dimension::WallMs,
            milliseconds(started.elapsed()).min(reserved[&Dimension::WallMs]),
        );
        if sandbox {
            used.insert(Dimension::SandboxMs, spent.load(Ordering::Relaxed));
        }
        if let Some(cap) = reserved.get(&Dimension::RetrievedTokens) {
            used.insert(Dimension::RetrievedTokens, returned.min(*cap));
        }
        (result, used, events)
    })
}

fn conventions(log: &Journal, repo: &Path) -> Value {
    let fallback = |reason: &str| json!({"status":reason,"trust":"data"});
    let Ok(config) = cfg(log) else {
        return fallback("invalid convention configuration");
    };
    let Some(generation) = log.manifest().generation.as_deref() else {
        return fallback("no pinned index generation for conventions");
    };
    if config.conventions.protected_refs.is_empty() {
        return fallback("no protected convention source configured");
    }
    let Ok(api) = crate::tools_cmd::local_api(repo, None, cerag_tools::Profile::Full, false) else {
        return fallback("the pinned index is unavailable");
    };
    let ctx = cerag_tools::CallContext::default();
    let mut policy = config.conventions;
    policy.protected_refs.retain(|reference| {
        api.engine
            .resolve(&ctx, None, Some(reference), false)
            .is_ok_and(|result| {
                result.scope.generation.as_deref() == Some(generation)
                    && result.scope.commit.as_deref() == Some(log.run().base())
            })
    });
    let files = cerag_tools::context_files::load(&api.engine, &ctx, None, &policy);
    if files.is_empty() {
        return fallback("no convention files passed protected-ref policy");
    }
    let files = files
        .into_iter()
        .map(|(file, text)| json!({"file":file,"text":cerag_sandbox::output::redact(&text)}))
        .collect::<Vec<_>>();
    json!({"status":"loaded", "trust":"data", "files":files})
}

fn prepare(log: &mut Journal) -> Result<Value, String> {
    if log.run().state() != State::PrepareWorkspace {
        return Err("plan admission is required".into());
    }
    run_effect(
        log,
        "prepare_workspace",
        &json!({}),
        Usage::new(),
        false,
        |log, writer| {
            let meta = writer
                .create_managed(&workspace_id(log), log.run().base())
                .map_err(|e| e.message)?;
            let record = record_checkpoint(log, &meta, "")?;
            let conventions = conventions(log, &meta.repo);
            let build = json!({"base":meta.base,"available":dynamic_build(log,&meta)?});
            Ok(Effect {
                value: json!({"workspace":meta.id,"conventions":conventions}),
                events: vec![
                    record,
                    artifact(log, "conventions", &conventions)?,
                    artifact(log, "build_validation", &build)?,
                    transition(
                        Event::WorkspaceReady,
                        "workspace pinned and convention availability recorded",
                    ),
                ],
            })
        },
    )
}

fn plan(log: &mut Journal, args: Value) -> Result<Value, String> {
    if log.run().state() != State::Plan {
        return Err("a plan can only be submitted during planning".into());
    }
    let plan: Plan = data(args.clone())?;
    if plan.paths.is_empty()
        || plan.paths.len() > 20
        || plan.paths.iter().any(|path| {
            path.is_empty()
                || path.starts_with('/')
                || path == "**"
                || path.split('/').any(|part| part == ".." || part == ".git")
        })
    {
        return Err("plan requires 1–20 scoped paths or globs".into());
    }
    let config = cfg(log)?;
    run_effect(log, "plan", &args, Usage::new(), false, |log, _| {
        Ok(Effect {
            value: json!({"planned":true}),
            events: vec![
                artifact(log, "plan", &args)?,
                transition(
                    Event::Planned {
                        approval: config.require_approval,
                    },
                    "validated structured plan",
                ),
            ],
        })
    })?;
    if !config.require_approval {
        prepare(log)?;
    }
    status(log)
}

fn rebase(log: &mut Journal, expected: &str) -> Result<Value, String> {
    if log.run().state() != State::AwaitRebase {
        return Err("run is not waiting for a rebase".into());
    }
    let repo = Repo::open(&log.manifest().repository).map_err(string_error)?;
    let base = repo.resolve(&log.manifest().target).map_err(string_error)?;
    if base != expected || base == log.run().base() {
        return Err("approve the exact current target commit to rebase".into());
    }
    run_effect(
        log,
        "rebase",
        &json!({"base":base}),
        Usage::new(),
        false,
        |log, writer| {
            let mut meta = workspace(log, writer)?;
            let (_, blob) = checkpoint(log).ok_or("no checkpoint")?;
            let patch = String::from_utf8(log.load(blob).map_err(string_error)?).map_err(string_error)?;
            let checkout = tempfile::tempdir_in(log.dir()).map_err(string_error)?;
            let mut trees = cerag_verify::trees::Trees::new(
                &meta.repo,
                &base,
                checkout.path(),
                &patch,
                cerag_verify::patch::parse(&patch),
            )?;
            trees
                .check()
                .map_err(|e| format!("rebase conflicts with the approved base: {e}"))?;
            let clean = trees.fresh("rebase-base")?;
            meta.base.clone_from(&base);
            writer
                .store_managed_recipe(&meta, &clean)
                .map_err(|e| e.message)?;
            writer
                .workspaces
                .restore_checkpoint(&meta, Some(&log.dir().join("blobs").join(blob.digest())))?;
            let patch = writer.workspaces.diff(&meta)?;
            let validation = json!({"base":base, "available":dynamic_build(log,&meta)?});
            Ok(Effect {
                value: json!({"base":base}),
                events: vec![
                    record_checkpoint(log, &meta, &patch)?,
                    artifact(log, "build_validation", &validation)?,
                    transition(
                        Event::Rebased(base.clone()),
                        "operator approved base and patch reapplied",
                    ),
                    transition(
                        Event::Changed(Candidate::new(&base, &patch)),
                        "rebased candidate requires full verification",
                    ),
                ],
            })
        },
    )
}

fn reproducible(log: &Journal) -> Result<(), String> {
    if cfg(log)?.defect {
        document(log, "reproduction")?;
    }
    Ok(())
}

fn managed_tool(log: &mut Journal, name: &str, args: Value) -> Result<Value, String> {
    let caps = caps(log)?;
    let mut result = managed_tool_with(log, &caps, name, args)?;
    let warnings = budget::warnings(log)?;
    if !warnings.is_empty()
        && let Some(result) = result.as_object_mut()
    {
        result.insert("budget_warnings".into(), json!(warnings));
    }
    Ok(result)
}

fn managed_tool_with(
    log: &mut Journal,
    caps: &Capabilities,
    name: &str,
    mut args: Value,
) -> Result<Value, String> {
    if Tool::resolve(name) == Some(Tool::Workspace) && args["action"] == "open" {
        args.as_object_mut()
            .ok_or("expected workspace arguments")?
            .remove("action");
        return managed_tool_with(log, caps, "open", args);
    }
    let (tool, mut bound) = dispatch::authorize(caps, name, &args)?;
    let agent_usage = [(Dimension::ToolCalls, 1)].into();
    match tool {
        Tool::Check => check(log, agent_usage),
        Tool::RequestProposal => propose(log),
        Tool::Open | Tool::Workspace | Tool::Edit => {
            if tool == Tool::Edit {
                if !matches!(log.run().state(), State::Edit | State::SelfReview) {
                    return Err("repair diagnosis or plan admission is required before editing".into());
                }
                reproducible(log)?;
                bound["format"] = json!(false);
            }
            let operation = if tool == Tool::Open {
                bound["action"] = json!("open");
                "workspace"
            } else {
                tool.name()
            };
            run_effect(log, tool.name(), &bound, agent_usage, false, |log, writer| {
                let meta = workspace(log, writer)?;
                let value = match (tool, bound["action"].as_str()) {
                    (Tool::Workspace, Some("diff")) => json!({"workspace":meta.id,"base":meta.base,
                        "diff":cerag_sandbox::output::redact(&writer.workspaces.diff(&meta)?),"trust":"data"}),
                    (Tool::Workspace, Some("status")) => json!({"workspace":meta.id,"base":meta.base,
                        "changed":writer.workspaces.status(&meta)?}),
                    _ => {
                        let mut value = writer
                            .call(operation, &bound)
                            .map_err(|e| cerag_sandbox::output::redact(&e.message))?;
                        if tool == Tool::Open {
                            if let Some(text) = value["text"].as_str() {
                                value["text"] = json!(cerag_sandbox::output::redact(text));
                            }
                            value["trust"] = json!("data");
                        }
                        value
                    }
                };
                let mut effect = Effect::value(value);
                if tool == Tool::Edit {
                    let patch = writer.workspaces.diff(&meta)?;
                    let plan: Plan = data(document(log, "plan")?)?;
                    let changed = cerag_verify::patch::parse(&patch);
                    if changed.files.iter().any(|file| {
                        !plan
                            .paths
                            .iter()
                            .any(|pattern| cerag_verify::scope::glob(pattern, file.path()))
                    }) {
                        return Err("edit touched a path outside the approved plan".into());
                    }
                    effect.events.push(record_checkpoint(log, &meta, &patch)?);
                    effect.events.push(transition(
                        Event::Changed(Candidate::new(&meta.base, &patch)),
                        "guarded workspace edit",
                    ));
                }
                Ok(effect)
            })
        }
    }
}

fn check(log: &mut Journal, usage: Usage) -> Result<Value, String> {
    if !matches!(log.run().state(), State::Edit | State::Check) {
        return Err("a candidate must be in edit or check".into());
    }
    reproducible(log)?;
    if log.run().state() == State::Edit {
        let execution = execution_available(log)?;
        run_effect(
            log,
            "format",
            &json!({"validated":execution}),
            Usage::new(),
            execution,
            |log, writer| {
                let meta = workspace(log, writer)?;
                let formatting = if execution {
                    writer.format_managed(&meta).map_err(|e| e.message)?
                } else {
                    None
                };
                let patch = writer.workspaces.diff(&meta)?;
                if patch.is_empty() {
                    return Err("the candidate is empty".into());
                }
                let candidate = Candidate::new(&meta.base, &patch);
                let summary = match &formatting {
                    Some(out) => {
                        json!({"code":out.code,"killed":out.killed,"excerpt":cerag_verify::extras::distill(&out.text, "formatter", 35, 4096).excerpt})
                    }
                    None => json!({"status":if execution {"not applicable"} else {"build unavailable"}}),
                };
                let mut events = vec![
                    record_checkpoint(log, &meta, &patch)?,
                    transition(
                        Event::Changed(candidate.clone()),
                        "candidate captured after formatter",
                    ),
                    transition(Event::Formatted(candidate), "formatter outcome recorded"),
                ];
                if formatting
                    .as_ref()
                    .is_some_and(|out| out.code != Some(0) || out.killed)
                {
                    events.extend(failure(log, "format", &[summary.to_string()])?);
                }
                Ok(Effect {
                    value: summary,
                    events,
                })
            },
        )?;
    }
    if log.run().state() == State::Check {
        verify(log, false, usage)
    } else {
        status(log)
    }
}

fn progress(log: &Journal) -> Result<LoopEvidence, String> {
    log.entries()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Progress(value) => Some(data(value.clone())),
            _ => None,
        })
        .unwrap_or_else(|| {
            Ok(LoopEvidence {
                progress: Progress::default(),
                stage: String::new(),
                target: None,
                change_required: false,
                attempts: Default::default(),
            })
        })
}

fn failure(log: &Journal, stage: &str, evidence: &[String]) -> Result<Vec<Entry>, String> {
    let mut history = progress(log)?;
    let signatures = evidence
        .iter()
        .map(|excerpt| Progress::signature(stage, excerpt, &log.dir().display().to_string()))
        .collect::<Vec<_>>();
    let config = cfg(log)?;
    let bp = active_blueprint(log)?;
    let action = if stage == "verify" {
        Action::Verify
    } else {
        Action::Check
    };
    let repair_limit = bp.repair_limit(action).unwrap_or(0);
    let attempts = history.attempts.entry(stage.into()).or_default();
    *attempts = attempts.saturating_add(1);
    let repair = if *attempts > repair_limit {
        Repair::Escalate
    } else {
        history.progress.failure(stage, &signatures, 2, repair_limit)
    };
    history.change_required = repair == Repair::ChangeApproach;
    history.stage = stage.into();
    let blob = log
        .store(&serde_json::to_vec(evidence).map_err(string_error)?)
        .map_err(string_error)?;
    let digest = blob.digest().to_owned();
    let event = if repair == Repair::Escalate {
        Event::Stopped(Stop::NoProgress)
    } else {
        Event::Failed(digest)
    };
    let mut entries = vec![
        Entry::Artifact {
            kind: "failure".into(),
            content: blob,
        },
        Entry::Progress(serde_json::to_value(history).map_err(string_error)?),
        transition(event, format!("{stage} failed. Repair decision is {repair:?}")),
    ];
    if repair == Repair::Escalate
        && config.allow_draft
        && let Some(candidate) = log.run().candidate()
    {
        entries.push(artifact(
            log,
            "local_draft",
            &json!({"label":"partial draft, verification failed","candidate":candidate,"scope":"local only"}),
        )?);
    }
    Ok(entries)
}

fn propose(log: &mut Journal) -> Result<Value, String> {
    if log.run().state() == State::Verify {
        let result = verify(log, true, [(Dimension::ToolCalls, 1)].into())?;
        if log.run().state() != State::Propose {
            return Ok(result);
        }
    }
    if log.run().state() != State::Propose {
        return Err("proposal needs full independent verification of the reviewed candidate".into());
    }
    budget::observe_cancel(log)?;
    let candidate = log.run().candidate().ok_or("missing verified candidate")?.clone();
    let meta = workspace(log, &session(log, Box::new(StaticRunner)))?;
    let patch = session(log, Box::new(StaticRunner)).workspaces.diff(&meta)?;
    if Candidate::new(&meta.base, &patch) != candidate {
        return Err("the verified candidate is stale".into());
    }
    let repo = Repo::open(&log.manifest().repository).map_err(string_error)?;
    if repo.resolve(&log.manifest().target).map_err(string_error)? != candidate.base {
        log.transition(Event::TargetMoved, "target moved. An explicit rebase is required")
            .map_err(string_error)?;
        return status(log);
    }
    let seal = document(log, "seal")?;
    if seal["candidate"] != json!(candidate) {
        return Err("attestation is for a different candidate".into());
    }
    let config = cfg(log)?;
    if config.ci
        && let Some(last) = ci::last_reservation(log)?
    {
        let reason = if !ci::valid_round(last.round.saturating_add(1)) {
            Some("run has reserved both CI rounds")
        } else if last.candidate == candidate {
            Some("CI round failed and the candidate is unchanged")
        } else {
            None
        };
        if let Some(reason) = reason {
            let mut entries = vec![transition(Event::Stopped(Stop::NoProgress), reason)];
            if config.allow_draft {
                entries.push(artifact(
                    log,
                    "local_draft",
                    &json!({"label":"partial draft, CI cannot proceed","candidate":candidate,"scope":"local only"}),
                )?);
            }
            log.commit(entries).map_err(string_error)?;
            return status(log);
        }
    }
    let proposal = format!("p-{}", &candidate.patch[..12]);
    let body = json!({"proposal":proposal,"candidate":candidate,"status":"verified local proposal",
        "host_published":false,"created_ms":unix_ms()?});
    let artifact = artifact(log, "proposal", &body)?;
    let reservation = ci::propose(log, candidate, proposal, config.ci, vec![artifact])?;
    Ok(json!({"proposal":body,"ci_reservation":reservation,"state":log.run().state()}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Diagnosis {
    evidence: String,
    explanation: String,
    target: String,
}

#[derive(Deserialize)]
#[serde(tag = "op", content = "args", rename_all = "snake_case", deny_unknown_fields)]
enum AgentAction {
    Plan(Value),
    Reproduce {
        evidence: String,
    },
    Tool {
        name: String,
        args: Value,
    },
    DelegateOpen {
        paths: std::collections::BTreeSet<String>,
        path: String,
    },
    Review(Value),
    Diagnose(Value),
    Escalate {
        reason: String,
    },
    Acceptance {
        id: String,
        status: AcceptanceStatus,
    },
}

fn agent_action(log: &mut Journal, action: AgentAction) -> Result<Value, String> {
    budget::observe_cancel(log)?;
    match action {
        AgentAction::Plan(value) => plan(log, value),
        AgentAction::Tool { name, args } => managed_tool(log, &name, args),
        AgentAction::Reproduce { evidence }
            if cfg(log)?.defect && log.run().state() == State::Edit && !evidence.trim().is_empty() =>
        {
            run_effect(log, "reproduction", &json!({}), Usage::new(), false, |log, _| {
                let result = json!({"agent_observation":cerag_sandbox::output::redact(&evidence)});
                Ok(Effect {
                    value: result.clone(),
                    events: vec![artifact(log, "reproduction", &result)?],
                })
            })
        }
        AgentAction::DelegateOpen { paths, path } => {
            let parent = caps(log)?;
            let read = Grant {
                tools: [Tool::Open].into(),
                autonomy: Autonomy::A0,
            };
            let child = parent.delegate(&read, &read).restrict_reads(paths);
            managed_tool_with(log, &child, "open", json!({"path":path}))
        }
        AgentAction::Review(value) => {
            let review: Review = data(value.clone())?;
            if log.run().state() != State::SelfReview || review.summary.trim().is_empty() {
                return Err("review must describe a checked candidate".into());
            }
            let candidate = log.run().candidate().ok_or("missing candidate")?.clone();
            run_effect(log, "review", &value, Usage::new(), false, |log, _| {
                Ok(Effect {
                    value: json!({"reviewed":true}),
                    events: vec![
                        artifact(log, "review", &value)?,
                        transition(Event::Reviewed(candidate), "self-review recorded"),
                    ],
                })
            })
        }
        AgentAction::Diagnose(value) => {
            let diagnosis: Diagnosis = data(value.clone())?;
            let mut history = progress(log)?;
            let plan: Plan = data(document(log, "plan")?)?;
            let target_allowed = plan
                .paths
                .iter()
                .any(|pattern| cerag_verify::scope::glob(pattern, &diagnosis.target));
            if log.run().failure() != Some(&diagnosis.evidence)
                || diagnosis.explanation.trim().is_empty()
                || !target_allowed
            {
                return Err("diagnosis needs the current failure and a permitted repair target".into());
            }
            if history.change_required && history.target.as_deref() == Some(&diagnosis.target) {
                log.transition(
                    Event::Stopped(Stop::NoProgress),
                    "repeated failure without a different permitted repair target",
                )
                .map_err(string_error)?;
                return status(log);
            }
            history.target = Some(diagnosis.target);
            run_effect(log, "diagnosis", &value, Usage::new(), false, |log, _| {
                Ok(Effect {
                    value: json!({"diagnosed":true}),
                    events: vec![
                        artifact(log, "diagnosis", &value)?,
                        Entry::Progress(serde_json::to_value(history).map_err(string_error)?),
                        transition(
                            Event::Diagnosed(diagnosis.evidence),
                            "diagnosed actual failure evidence",
                        ),
                    ],
                })
            })
        }
        AgentAction::Escalate { reason } if !reason.trim().is_empty() => {
            let reason = cerag_sandbox::output::redact(&reason);
            let payload = json!({"reason":reason});
            run_effect(log, "escalate", &payload, Usage::new(), false, |log, _| {
                let mut events = vec![
                    artifact(log, "escalation", &payload)?,
                    transition(
                        Event::Stopped(Stop::Blocked),
                        "agent reported a blocking condition",
                    ),
                ];
                if cfg(log)?.allow_draft
                    && let Some(candidate) = log.run().candidate()
                {
                    events.push(artifact(
                        log,
                        "local_draft",
                        &json!({"label":"partial draft, run blocked",
                        "scope":"local only","candidate":candidate}),
                    )?);
                }
                Ok(Effect {
                    value: payload.clone(),
                    events,
                })
            })
        }
        AgentAction::Acceptance { id, status } => {
            let value = json!({"id":id, "status":status});
            run_effect(log, "acceptance", &value, Usage::new(), false, |_, _| {
                Ok(Effect {
                    value: value.clone(),
                    events: vec![Entry::Acceptance { id, status }],
                })
            })
        }
        _ => Err("action does not apply to the current blueprint or state".into()),
    }
}

fn drive(log: &mut Journal, replies: Vec<String>) -> Result<Value, String> {
    if log.manifest().mode != Mode::Reference {
        return Err("run mode is external".into());
    }
    let mut model = Recorded(replies.into());
    let mut results = Vec::new();
    let count = model.0.len();
    for _ in 0..count {
        let prompt = json!({"status":status(log)?, "conventions":document(log,"conventions").ok(),
            "latest_result":results.last()})
        .to_string();
        let known_reply = model.0.front().ok_or("missing recorded reply")?;
        let tokens = (prompt.len() + known_reply.len()) as u64;
        let reply = run_effect(
            log,
            "model",
            &json!({"prompt":prompt}),
            [(Dimension::ModelTokens, tokens), (Dimension::MicroUsd, 0)].into(),
            false,
            |_, _| Ok(Effect::value(json!(model.complete(&prompt)?))),
        )?;
        results.push(agent_action(
            log,
            data(serde_json::from_str(reply.as_str().ok_or("missing reply")?).map_err(string_error)?)?,
        )?);
        if matches!(
            log.run().state(),
            State::Stopped
                | State::AwaitCi
                | State::AwaitHumanReview
                | State::AwaitPlanApproval
                | State::AwaitRebase
        ) {
            break;
        }
    }
    Ok(json!({"results":results,"status":status(log)?}))
}

pub(crate) fn external_call(id: &str, tool: &str, args: Value) -> Result<Value, String> {
    let mut log = open(id)?;
    if log.manifest().mode != Mode::External {
        return Err("run mode is reference".into());
    }
    managed_tool(&mut log, tool, args)
}

fn resume(log: &mut Journal) -> Result<Value, String> {
    let cancellation = log.run().stop() == Some(&Stop::Cancelled) || Journal::cancel_requested(log.dir());
    if log.run().state() == State::Stopped && log.run().stop() != Some(&Stop::Cancelled) {
        return Err("this terminal outcome cannot be resumed".into());
    }
    if cancellation && log.run().state() != State::Stopped {
        let _ = budget::observe_cancel(log);
    }
    let config = cfg(log)?;
    recover(log, &config)?;
    restore(log)?;
    if cancellation {
        log.clear_cancel().map_err(string_error)?;
        log.transition(Event::Resumed, "restored last durable checkpoint")
            .map_err(string_error)?;
    } else {
        let recovery = artifact(
            log,
            "recovery",
            &json!({"checkpoint_restored":checkpoint(log).is_some()}),
        )?;
        log.commit(vec![recovery]).map_err(string_error)?;
    }
    if log.run().state() == State::PrepareWorkspace {
        prepare(log)?;
    }
    status(log)
}

fn complete_ci(log: &mut Journal, result: ResultEvent) -> Result<Value, String> {
    if log.run().state() == State::AwaitCi {
        budget::observe_cancel(log)?;
        let limits = cfg(log)?.limits;
        let proposal = document(log, "proposal")?;
        let created = proposal["created_ms"].as_u64().ok_or("missing CI wait start")?;
        let elapsed = unix_ms()?
            .checked_sub(created)
            .ok_or("clock moved backwards while awaiting CI")?;
        let remaining = budget::remaining(log, &limits)?[&Dimension::WallMs];
        if elapsed >= remaining {
            let reason = format!("CI wait used {elapsed} ms with {remaining} ms remaining");
            log.transition(Event::Stopped(Stop::Budget("wall_ms".into())), reason)
                .map_err(string_error)?;
            return Err("wall time exhausted awaiting CI".into());
        }
        // Identity must match before an unsolicited result can use any reserved time.
        if ci::pending(log)?.as_ref() == Some(&result.reservation) {
            budget::reserve(
                log,
                &limits,
                [(Dimension::WallMs, elapsed)].into(),
                |_, reserved| (Ok(()), reserved.clone(), Vec::new()),
            )?;
        }
    }
    Ok(json!({"accepted":ci::ingest(log,result)?,"state":log.run().state()}))
}

fn execute(args: &[&str]) -> Result<Value, String> {
    match args {
        ["start", id, file] => start(id, input(file)?),
        ["cancel", id] => {
            let path = dir(id)?;
            if !path.join("manifest.json").is_file() {
                return Err("run does not exist".into());
            }
            Journal::request_cancel(&path).map_err(string_error)?;
            if let Ok(mut log) = Journal::open(&path) {
                let _ = budget::observe_cancel(&mut log);
            }
            Ok(json!({"cancel_requested":true}))
        }
        ["status", id] => status(&open(id)?),
        ["resume", id] => resume(&mut open(id)?),
        ["rebase", id, base] => rebase(&mut open(id)?, base),
        ["report", id] => document(&open(id)?, "run_report"),
        ["drive", id, file] => drive(&mut open(id)?, input(file)?),
        ["action", id, file] => {
            let mut log = open(id)?;
            if log.manifest().mode != Mode::External {
                return Err("run mode is reference".into());
            }
            agent_action(&mut log, input(file)?)
        }
        ["call", id, tool, args] => {
            external_call(id, tool, serde_json::from_str(args).map_err(string_error)?)
        }
        ["approve-plan", id] => {
            let mut log = open(id)?;
            budget::observe_cancel(&mut log)?;
            log.transition(Event::PlanApproved, "operator approved plan")
                .map_err(string_error)?;
            prepare(&mut log)
        }
        ["review", id, decision] => {
            let mut log = open(id)?;
            budget::observe_cancel(&mut log)?;
            let event = match *decision {
                "approve" => Event::Stopped(Stop::Success),
                "reject" => Event::Stopped(Stop::Rejected),
                "revise" => Event::RevisionRequested,
                _ => return Err("expected approve, reject or revise".into()),
            };
            log.transition(event, "operator review").map_err(string_error)?;
            status(&log)
        }
        ["ci-result", id, file] => {
            let mut log = open(id)?;
            let mut result: ResultEvent = input(file)?;
            result.excerpt = cerag_sandbox::output::redact(&result.excerpt);
            complete_ci(&mut log, result)
        }
        ["replay", id] => replay(id),
        _ => Err(USAGE.into()),
    }
}

pub(crate) fn command(args: &[&str]) -> ExitCode {
    match execute(args) {
        Ok(value) => {
            println!("{value:#}");
            ExitCode::SUCCESS
        }
        Err(error) => crate::index_cmd::fail(error),
    }
}

fn replay(id: &str) -> Result<Value, String> {
    let log = Journal::inspect(&dir(id)?).map_err(string_error)?;
    active_blueprint(&log)?;
    let mut occurrences = 0;
    for entry in log.entries() {
        if let Entry::Intent {
            id,
            operation,
            request_hash,
            arguments,
        } = entry
        {
            let args = String::from_utf8(log.load(arguments).map_err(string_error)?).map_err(string_error)?;
            if *request_hash != cerag_telemetry::recorder::request_hash(operation, &json!(args)) {
                return Err(format!("replay diverged at action {id} ({operation})"));
            }
            occurrences += 1;
        }
    }
    Ok(
        json!({"mode":"journal replay","occurrences":occurrences,"effects_executed":0,"status":status(&log)?,"unresolved_action":latest_intent(&log).map(|(id,name)| json!({"id":id,"operation":name}))}),
    )
}

struct ManagedMcp {
    run: String,
    definitions: Vec<cerag_tools::tools::ToolDef>,
}

impl cerag_api::Operations for ManagedMcp {
    fn definitions(&self) -> Vec<cerag_tools::tools::ToolDef> {
        self.definitions.clone()
    }

    fn call(
        &self,
        name: &str,
        args: &Value,
        _: &cerag_tools::CallContext,
        _: Option<&str>,
    ) -> cerag_api::Response {
        match external_call(&self.run, name, args.clone()) {
            Ok(value) => cerag_api::Response {
                text: value.to_string(),
                structured: value,
                is_error: false,
                exit_code: 0,
                citations: vec![],
            },
            Err(error) => cerag_api::internal_error(&error),
        }
    }
}

pub(crate) fn mcp_external(id: &str) -> ExitCode {
    let result = (|| {
        let log = open(id)?;
        if log.manifest().mode != Mode::External {
            return Err("run mode is reference".into());
        }
        let caps = caps(&log)?;
        let definitions = caps.visible().map(|tool| {
            let (description, input) = match tool {
                Tool::Workspace => ("Inspect the assigned workspace.", json!({"type":"object","properties":{"action":{"enum":["status","diff"]}},"required":["action"]})),
                Tool::Open => ("Read anchored lines in the assigned workspace.", json!({"type":"object","properties":{"path":{"type":"string"},"start":{"type":"integer"},"end":{"type":"integer"}},"required":["path"]})),
                Tool::Edit => ("Apply guarded write-profile edit operations.", json!({"type":"object","properties":{"operations":{"type":"array","items":{"type":"object"}}},"required":["operations"]})),
                Tool::Check => ("Run the controller's preliminary checks.", json!({"type":"object","properties":{}})),
                Tool::RequestProposal => ("Request independent verification and local proposal preparation.", json!({"type":"object","properties":{}})),
            };
            cerag_tools::tools::ToolDef {
                name: tool.name(), title: tool.name(), description,
                input, core: false,
            }
        }).collect();
        drop(log);
        cerag_mcp::serve_stdio(ManagedMcp {
            run: id.into(),
            definitions,
        })
        .map_err(string_error)
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => crate::index_cmd::fail(error),
    }
}
