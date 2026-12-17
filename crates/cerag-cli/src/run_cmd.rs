//! Local run entry points for the two managed drivers.

use crate::policy_gate::{self, Action as PolicyAction, Caller, Resource};
use cerag_agent::blueprint::{
    Action, Blueprint, FIX_DEFECT, FIX_DEFECT_V2, GENERAL_CHANGE, GENERAL_CHANGE_V2,
};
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

mod change_eval;
mod detection;
mod intent;
mod planning;
mod reproduction;
pub(crate) mod review;
mod verification;
use verification::{dynamic_build, execution_available, verify};

const USAGE: &str = "usage: cerag run start ID CONFIG.json | status ID | cancel ID | resume ID | drive ID REPLIES.json | action ID FILE | call ID TOOL JSON | show ID KIND | ci-result ID FILE | replay ID | eval --out DIR";
const REFERENCE_INSTRUCTIONS: &str = include_str!("../reference-agent-v1.md");
const CHANGE_PLAN_SCHEMA: &str = include_str!("../change-plan-v2.schema.json");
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
    require_proposal_approval: bool,
    #[serde(default)]
    ci: bool,
    #[serde(default)]
    allow_draft: bool,
    #[serde(default)]
    acceptance: Vec<cerag_agent::record::Criterion>,
    #[serde(default = "local_tenant")]
    tenant: String,
    #[serde(default)]
    proposal_repo: Option<String>,
    #[serde(default)]
    injection_classifier_replies: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    conventions: cerag_tools::context_files::Policy,
    #[serde(default)]
    intake: Option<planning::Intake>,
    #[serde(default)]
    intake_reply: Option<String>,
    #[serde(default)]
    plan_version: Option<u32>,
    #[serde(default)]
    intent_replies: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    limits: Usage,
    defect: bool,
    require_approval: bool,
    #[serde(default)]
    require_proposal_approval: bool,
    ci: bool,
    allow_draft: bool,
    conventions: cerag_tools::context_files::Policy,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    intent_replies: Vec<String>,
    #[serde(default)]
    proposal_repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    background: Option<BackgroundRun>,
    #[serde(default)]
    injection_classifier_replies: std::collections::BTreeMap<String, String>,
}

fn local_tenant() -> String {
    "local".into()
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

pub(crate) fn open(id: &str) -> Result<Journal, String> {
    Journal::open(&dir(id)?).map_err(string_error)
}

fn cfg(log: &Journal) -> Result<Config, String> {
    data(log.manifest().configuration.clone())
}

fn blueprint(defect: bool, version: u32) -> Result<&'static str, String> {
    match (defect, version) {
        (true, 1) => Ok(FIX_DEFECT),
        (false, 1) => Ok(GENERAL_CHANGE),
        (true, 2) => Ok(FIX_DEFECT_V2),
        (false, 2) => Ok(GENERAL_CHANGE_V2),
        _ => Err("unsupported planning version".into()),
    }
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
    start_with_background(id, request, None)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct BackgroundRun {
    pub(crate) base: String,
    pub(crate) autonomy: Autonomy,
    pub(crate) paths: Vec<String>,
    pub(crate) model: String,
}

/// A background plan names exact paths, each inside its task category's globs.
fn background_plan_paths(background: &BackgroundRun, paths: &[String]) -> Result<(), String> {
    for path in paths {
        if path.bytes().any(|byte| b"*?[]{}".contains(&byte))
            || cerag_git::check_path(path).is_err()
            || !background
                .paths
                .iter()
                .any(|pattern| cerag_verify::scope::glob(pattern, path))
        {
            return Err("background plan requires exact paths in its task category".into());
        }
    }
    Ok(())
}

pub(crate) fn start_background(id: &str, request: Value, background: BackgroundRun) -> Result<Value, String> {
    start_with_background(id, data(request)?, Some(background))
}

fn start_with_background(
    id: &str,
    request: Start,
    background: Option<BackgroundRun>,
) -> Result<Value, String> {
    let path = dir(id)?;
    let repository = request.repository.canonicalize().map_err(string_error)?;
    let proposal_repo = request
        .proposal_repo
        .map(|name| {
            let input = cerag_core::trust::Labeled::system(name);
            cerag_policy::flow::repository(&input).map(str::to_ascii_lowercase)
        })
        .transpose()?;
    if proposal_repo.is_some() {
        cerag_policy::flow::base_branch(&cerag_core::trust::Labeled::system(request.target.clone()))?;
    }
    let home = cerag_daemon::paths::home();
    let tenant = &request.tenant;
    if request.injection_classifier_replies.len() > 32
        || request
            .injection_classifier_replies
            .values()
            .any(|reply| reply.len() > 256)
    {
        return Err("recorded injection classifier fixture exceeds the local limit".into());
    }
    if tenant.is_empty()
        || policy_gate::write_disabled(&home, tenant, &repository.to_string_lossy())?
        || proposal_repo
            .as_deref()
            .map(|repo| policy_gate::write_disabled(&home, tenant, repo))
            .transpose()?
            .unwrap_or(false)
    {
        return Err("run intake denied by write-disabled policy or invalid tenant".into());
    }
    let repo = Repo::open(&repository).map_err(string_error)?;
    let base = repo.resolve(&request.target).map_err(string_error)?;
    if background.as_ref().is_some_and(|run| run.base != base) {
        return Err("target moved before background run started".into());
    }
    let yaml = if let Some(file) = request.blueprint_file {
        std::fs::read_to_string(file).map_err(string_error)?
    } else {
        let version =
            request
                .plan_version
                .unwrap_or(if request.intake.is_some() || request.intake_reply.is_some() {
                    2
                } else {
                    1
                });
        blueprint(request.defect, version)?.to_owned()
    };
    if yaml.len() > MAX_EXCHANGE {
        return Err("blueprint exceeds the local size limit".into());
    }
    let compiled = Blueprint::parse(&yaml)?;
    if (compiled.blueprint == "fix-defect") != request.defect {
        return Err("blueprint does not match the requested task type".into());
    }
    if request
        .plan_version
        .is_some_and(|version| version != compiled.version)
    {
        return Err("plan version must match the blueprint version".into());
    }
    if compiled.version == 1
        && (request.intake.is_some() || request.intake_reply.is_some() || !request.intent_replies.is_empty())
    {
        return Err("structured intake and intent replies require a version-two blueprint".into());
    }
    if request.intake.is_some() && request.intake_reply.is_some() {
        return Err("supply one intake source".into());
    }
    let task = cerag_sandbox::output::redact(&request.task);
    let intake = if let Some(reply) = request.intake_reply {
        Some(planning::intake(&mut Recorded([reply].into()), &task)?)
    } else {
        request.intake
    };
    let missing = compiled.version == 2
        && (task.trim().is_empty() || intake.as_ref().is_none_or(planning::Intake::missing));
    if compiled.version == 2 && !missing && request.generation.as_deref().is_none_or(str::is_empty) {
        return Err("version-two planning requires the target's indexed generation ID".into());
    }
    let acceptance = if let Some(intake) = &intake {
        if !request.acceptance.is_empty() {
            return Err("put acceptance criteria in the intake for version-two runs".into());
        }
        intake
            .acceptance
            .iter()
            .map(|item| cerag_agent::record::Criterion {
                id: item.id.clone(),
                text: cerag_sandbox::output::redact(&item.text),
            })
            .collect()
    } else {
        request.acceptance
    };
    let config = Config {
        limits: budget::offline_limits(),
        defect: request.defect,
        require_approval: request.require_approval,
        require_proposal_approval: request.require_proposal_approval,
        proposal_repo,
        background,
        injection_classifier_replies: request.injection_classifier_replies,
        ci: request.ci,
        allow_draft: request.allow_draft,
        conventions: request.conventions,
        intent_replies: request
            .intent_replies
            .into_iter()
            .map(|reply| cerag_sandbox::output::redact(&reply))
            .collect(),
    };
    let mut log = Journal::create(
        path.parent().ok_or("missing run root")?,
        Manifest {
            id: id.into(),
            mode: request.mode,
            task,
            requester: request.requester,
            repository,
            scope: request.tenant,
            target: request.target,
            base,
            generation: request.generation,
            models: match request.mode {
                Mode::Reference => vec![
                    config
                        .background
                        .as_ref()
                        .map_or_else(|| "recorded".into(), |run| run.model.clone()),
                ],
                Mode::External => vec!["external:unobserved".into()],
            },
            blueprint_hash: blake3::hash(yaml.as_bytes()).to_hex().to_string(),
            configuration: serde_json::to_value(config).map_err(string_error)?,
            acceptance,
        },
    )
    .map_err(string_error)?;
    let blueprint = artifact(&log, "blueprint", &json!(yaml))?;
    let mut entries = vec![blueprint];
    entries.extend(detection::observation(
        &log,
        "ingestion",
        "task",
        &json!(log.manifest().task),
    )?);
    if let Some(intake) = &intake {
        entries.extend(detection::observation(
            &log,
            "ingestion",
            "intake",
            &json!(intake),
        )?);
    }
    if compiled.version == 2 {
        entries.push(artifact(
            &log,
            "intake",
            &serde_json::to_value(intake).map_err(string_error)?,
        )?);
        entries.push(artifact(
            &log,
            "reference_instructions",
            &json!(REFERENCE_INSTRUCTIONS),
        )?);
    }
    entries.push(if missing {
        transition(
            Event::Stopped(Stop::MissingInformation),
            "blocking ambiguity or incomplete intake",
        )
    } else {
        transition(Event::BeginPlan, "base and blueprint pinned at intake")
    });
    log.commit(entries).map_err(string_error)?;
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
    let mut snapshot = json!({"id":log.manifest().id,"run":log.run(),"acceptance":acceptance,
        "workspace":workspace,"failure_evidence":failure_evidence,
        "usage":budget::usage(log)?, "warnings":budget::warnings(log)?, "progress":progress});
    for kind in ["intake", "plan_checks"] {
        if let Ok(payload) = document(log, kind) {
            snapshot[kind] = payload;
        }
    }
    Ok(snapshot)
}

pub(crate) fn document(log: &Journal, kind: &str) -> Result<Value, String> {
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

pub(crate) fn artifact(log: &Journal, kind: &str, payload: &Value) -> Result<Entry, String> {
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

pub(crate) fn checkpoint(log: &Journal) -> Option<(&str, &cerag_agent::record::Blob)> {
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

fn campaign_overlay(log: &Journal, meta: &Meta) -> Result<Option<String>, String> {
    let config = cfg(log)?;
    if !config.background.is_some_and(|run| run.autonomy == Autonomy::A4) {
        return Ok(None);
    }
    let manifest = log.manifest();
    let repository = config.proposal_repo.ok_or("campaign repository is unavailable")?;
    let namespace = blake3::hash(format!("{}\n{repository}", manifest.scope).as_bytes());
    let root = cerag_daemon::paths::home()
        .join("background-index")
        .join(namespace.to_hex().as_str());
    let index = cerag_catalog::Index::open(root).map_err(string_error)?;
    let repo = Repo::open(&manifest.repository).map_err(string_error)?;
    if index
        .catalog
        .base_for_commit(&repository, &meta.base)
        .map_err(string_error)?
        .is_none()
    {
        cerag_catalog::ingest::ingest(
            &repo,
            &index.store,
            &index.catalog,
            &cerag_catalog::IngestOptions {
                repo_name: repository.clone(),
                rev: meta.base.clone(),
                ref_name: meta.base.clone(),
                config_hash: "bp52-campaign".into(),
                isolation: crate::index_cmd::parse_isolation(),
            },
        )
        .map_err(string_error)?;
    }
    let worktree = Repo::open(&meta.dir).map_err(string_error)?;
    cerag_daemon::overlay::update(&worktree, &index, &repository, &meta.id)?;
    Ok(Some(cerag_catalog::overlay_ref(&meta.id)))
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
    if (!matches!(
        name,
        "open"
            | "workspace"
            | "model"
            | "search"
            | "symbol"
            | "references"
            | "outline"
            | "impact"
            | "tests"
            | "context_pack"
            | "repo_map"
            | "plan_research"
    ) || latest_intent(log).is_some())
        && write_disabled(log)?
    {
        return Err("policy denied by write-disabled".into());
    }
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
            if reserved.contains_key(&Dimension::ToolCalls) || name == "plan_research" {
                let output = match &value {
                    Ok(value) => value.clone(),
                    Err(error) => json!(error),
                };
                events.extend(detection::observation(log, "tool-result", name, &output)?);
            }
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
            let overlay = campaign_overlay(log, &meta)?;
            let conventions = if active_blueprint(log)?.version == 2 {
                document(log, "conventions")?
            } else {
                conventions(log, &meta.repo)
            };
            let detections = detection::observation(log, "ingestion", "conventions", &conventions)?;
            let build = json!({"base":meta.base,"available":dynamic_build(log,&meta)?});
            Ok(Effect {
                value: json!({"workspace":meta.id,"conventions":conventions,"overlay":overlay}),
                events: vec![
                    record,
                    artifact(log, "conventions", &conventions)?,
                    artifact(log, "build_validation", &build)?,
                    transition(
                        Event::WorkspaceReady,
                        "workspace pinned and convention availability recorded",
                    ),
                ]
                .into_iter()
                .chain(detections)
                .collect(),
            })
        },
    )
}

fn plan(log: &mut Journal, args: Value) -> Result<Value, String> {
    if log.run().state() != State::Plan {
        return Err("a plan can only be submitted during planning".into());
    }
    let config = cfg(log)?;
    let version = active_blueprint(log)?.version;
    let structured = if version == 2 {
        Some(data::<planning::ChangePlan>(args.clone())?)
    } else {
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
        if let Some(background) = &config.background {
            background_plan_paths(background, &plan.paths)?;
        }
        None
    };
    let result = run_effect(log, "plan", &args, Usage::new(), false, |log, _| {
        let mut events = vec![artifact(log, "plan", &args)?];
        let mut approval = config.require_approval;
        if let Some(plan) = structured {
            let checks = planning::validate(log, &plan)?;
            approval |= checks["approval_required"] == true;
            events.push(artifact(log, "plan_checks", &checks)?);
        }
        events.push(transition(
            Event::Planned { approval },
            "validated structured plan",
        ));
        Ok(Effect {
            value: json!({"planned":true,"approval":approval}),
            events,
        })
    })?;
    if result["approval"] == false {
        prepare(log)?;
    }
    status(log)
}

fn rebase(log: &mut Journal, expected: &str) -> Result<Value, String> {
    if active_blueprint(log)?.version == 2 {
        return Err("start a new run with a generation and plan pinned to the new base".into());
    }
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
        let evidence = document(log, "reproduction")?;
        if active_blueprint(log)?.version == 2 && evidence["base"] != log.run().base() {
            return Err("reproduction must apply to the pinned base".into());
        }
    }
    Ok(())
}

fn write_disabled(log: &Journal) -> Result<bool, String> {
    let manifest = log.manifest();
    let config = cfg(log)?;
    let home = cerag_daemon::paths::home();
    let local = policy_gate::write_disabled(&home, &manifest.scope, &manifest.repository.to_string_lossy())?;
    Ok(local
        || config
            .proposal_repo
            .as_deref()
            .map(|repo| policy_gate::write_disabled(&home, &manifest.scope, repo))
            .transpose()?
            .unwrap_or(false))
}

fn admission(
    log: &mut Journal,
    caller: Caller<'_>,
    action: PolicyAction<'_>,
    write: bool,
) -> Result<(), String> {
    let repository = log.manifest().repository.to_string_lossy().into_owned();
    let resource = Resource::local(&repository, write && write_disabled(log)?);
    policy_gate::admit(log, caller, action, resource)
}

fn agent_admission(log: &mut Journal, name: &str, capability: bool, write: bool) -> Result<(), String> {
    admission(
        log,
        Caller::Agent { capability },
        PolicyAction::Agent { name, write },
        write,
    )
}

fn operator_admission(log: &mut Journal, name: &str) -> Result<policy_gate::Operator, String> {
    let operator = policy_gate::operator(&cerag_daemon::paths::home());
    admission(
        log,
        Caller::Operator(operator.as_ref().ok()),
        PolicyAction::Operator(name),
        true,
    )?;
    operator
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
    let (tool, mut bound) = dispatch::bind(caps, name, &args)?;
    if tool == Tool::Edit {
        let _: Vec<cerag_write::edit::Op> = data(bound["operations"].clone())?;
    }
    agent_admission(
        log,
        tool.name(),
        caps.allows(caps.scope(), tool),
        matches!(tool, Tool::Edit | Tool::Check | Tool::RequestProposal),
    )?;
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
                    let plan = planning::scope_plan(log)?;
                    let changed = cerag_verify::patch::parse(&patch);
                    let strict = active_blueprint(log)?.version == 2 || cfg(log)?.background.is_some();
                    let allowed = |path: &str| {
                        plan.paths.iter().any(|pattern| {
                            if strict {
                                pattern == path
                            } else {
                                cerag_verify::scope::glob(pattern, path)
                            }
                        })
                    };
                    if changed.files.iter().any(|file| {
                        !allowed(file.path())
                            || strict && file.old_path.as_deref().is_some_and(|path| !allowed(path))
                    }) {
                        return Err("edit touched a path outside the approved plan".into());
                    }
                    if let Some(overlay) = campaign_overlay(log, &meta)? {
                        effect.value["overlay"] = json!(overlay);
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
    if write_disabled(log)? {
        return Err("policy denied by write-disabled".into());
    }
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
    if config.require_proposal_approval
        && !document(log, "proposal_approval").is_ok_and(|approval| approval["seal"] == seal["report"])
    {
        return Ok(
            json!({"status":"proposal approval required","candidate":candidate,"state":log.run().state()}),
        );
    }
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
    let mut body = json!({"proposal":proposal,"candidate":candidate,"status":"verified local proposal",
        "host_published":false,"created_ms":unix_ms()?});
    body["plan"] = document(log, "plan")?;
    if active_blueprint(log)?.version == 2 {
        body["plan_checks"] = document(log, "plan_checks")?;
        body["intent"] = document(log, "intent")?;
    }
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
    Reproduce(Value),
    Research(planning::Research),
    Read {
        name: String,
        args: Value,
    },
    ConflictingTest {
        file: String,
        test: String,
        reason: String,
    },
    MissingInformation {
        questions: Vec<String>,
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
    NoChange {
        reason: String,
    },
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
        AgentAction::NoChange { reason }
            if cfg(log)?.background.is_some()
                && log.run().state() == State::Edit
                && !reason.trim().is_empty() =>
        {
            let writer = session(log, Box::new(StaticRunner));
            let meta = workspace(log, &writer)?;
            if !writer.workspaces.diff(&meta)?.is_empty() {
                return Err("no-change outcome requires an empty workspace diff".into());
            }
            stop_with(
                log,
                Stop::NoChange,
                "no_change",
                json!({"reason":cerag_sandbox::output::redact(&reason)}),
            )
        }
        AgentAction::Tool { name, args } => managed_tool(log, &name, args),
        AgentAction::Research(request) if active_blueprint(log)?.version == 2 => {
            planning::research(log, request)
        }
        AgentAction::Read { name, args } if active_blueprint(log)?.version == 2 => {
            planning::read(log, &name, args)
        }
        AgentAction::Reproduce(args) if active_blueprint(log)?.version == 2 => {
            reproduction::reproduce(log, args)
        }
        AgentAction::Reproduce(args) if cfg(log)?.defect && log.run().state() == State::Edit => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct LegacyReproduction {
                evidence: String,
            }
            let LegacyReproduction { evidence } = data(args)?;
            if evidence.trim().is_empty() {
                return Err("reproduction evidence is required".into());
            }
            run_effect(log, "reproduction", &json!({}), Usage::new(), false, |log, _| {
                let result = json!({"agent_observation":cerag_sandbox::output::redact(&evidence)});
                Ok(Effect {
                    value: result.clone(),
                    events: vec![artifact(log, "reproduction", &result)?],
                })
            })
        }
        AgentAction::ConflictingTest { file, test, reason }
            if active_blueprint(log)?.version == 2
                && matches!(log.run().state(), State::Plan | State::Edit | State::Diagnose)
                && cerag_git::check_path(&file).is_ok()
                && !test.trim().is_empty()
                && !reason.trim().is_empty() =>
        {
            stop_with(
                log,
                Stop::Blocked,
                "conflicting_test",
                json!({"file":file,"test":test,"reason":reason}),
            )
        }
        AgentAction::MissingInformation { questions }
            if active_blueprint(log)?.version == 2
                && log.run().state() == State::Plan
                && !questions.is_empty()
                && questions.iter().all(|question| !question.trim().is_empty()) =>
        {
            stop_with(
                log,
                Stop::MissingInformation,
                "missing_information",
                json!({"questions":questions}),
            )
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
            let plan = planning::scope_plan(log)?;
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

fn stop_with(log: &mut Journal, reason: Stop, kind: &str, payload: Value) -> Result<Value, String> {
    run_effect(log, kind, &payload, Usage::new(), false, |log, _| {
        Ok(Effect {
            events: vec![
                artifact(log, kind, &payload)?,
                transition(Event::Stopped(reason), kind),
            ],
            value: payload.clone(),
        })
    })
}

fn drive(log: &mut Journal, replies: Vec<String>) -> Result<Value, String> {
    if log.manifest().mode != Mode::Reference {
        return Err("run mode is external".into());
    }
    let lengths = replies.iter().map(String::len).collect::<Vec<_>>();
    drive_chat(log, &mut Recorded(replies.into()), lengths)
}

fn drive_chat(
    log: &mut Journal,
    model: &mut dyn Chat,
    reply_byte_limits: impl IntoIterator<Item = usize>,
) -> Result<Value, String> {
    let mut results = Vec::new();
    let background = cfg(log)?.background;
    for reply_limit in reply_byte_limits {
        if log.run().state() == State::Stopped {
            break;
        }
        let mut prompt = json!({"status":status(log)?, "conventions":document(log,"conventions").ok(),
            "latest_result":results.last(), "review_feedback":document(log, "review_feedback").ok()});
        if let Some(run) = &background {
            prompt["task"] = json!(log.manifest().task);
            prompt["allowed_paths"] = json!(run.paths);
            prompt["plan"] = document(log, "plan").unwrap_or(Value::Null);
        }
        if active_blueprint(log)?.version == 2 {
            prompt["instructions"] = document(log, "reference_instructions")?;
            prompt["task"] = json!(log.manifest().task);
            if log.run().state() == State::Plan {
                prompt["plan_schema"] = serde_json::from_str(CHANGE_PLAN_SCHEMA).map_err(string_error)?;
            }
            prompt["plan"] = document(log, "plan").unwrap_or(Value::Null);
            prompt["intent"] = document(log, "intent").unwrap_or(Value::Null);
        }
        let prompt = prompt.to_string();
        let tokens = prompt.len().saturating_add(reply_limit) as u64;
        let reply = run_effect(
            log,
            "model",
            &json!({"prompt":prompt}),
            [(Dimension::ModelTokens, tokens), (Dimension::MicroUsd, 0)].into(),
            false,
            |_, _| {
                let reply = model.complete(&prompt)?;
                if reply.len() > reply_limit {
                    return Err("reference model reply exceeded its reserved size".into());
                }
                Ok(Effect::value(json!(reply)))
            },
        )?;
        results.push(agent_action(
            log,
            data(serde_json::from_str(reply.as_str().ok_or("missing reply")?).map_err(string_error)?)?,
        )?);
        if cfg(log)?.require_proposal_approval && log.run().state() == State::Propose {
            break;
        }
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

pub(crate) fn execute_background(log: &mut Journal, model: &mut dyn Chat) -> Result<(), String> {
    let config = cfg(log)?;
    if config.background.is_none() {
        return Err("run is not a background run".into());
    }
    if matches!(
        log.run().state(),
        State::Stopped
            | State::AwaitCi
            | State::AwaitHumanReview
            | State::AwaitPlanApproval
            | State::AwaitRebase
    ) {
        return Ok(());
    }
    recover(log, &config)?;
    restore(log)?;
    if log.run().state() == State::PrepareWorkspace {
        prepare(log)?;
    }
    if log.run().state() == State::Propose {
        propose(log)?;
    } else {
        drive_chat(log, model, std::iter::repeat_n(4096, 16))?;
    }
    Ok(())
}

pub(crate) fn cancel_background(id: &str) -> Result<(), String> {
    let path = dir(id)?;
    if path.join("manifest.json").is_file() {
        Journal::request_cancel(&path).map_err(string_error)?;
    }
    Ok(())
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
        ["resume", id] => {
            let mut log = open(id)?;
            agent_admission(&mut log, "resume", true, true)?;
            resume(&mut log)
        }
        ["rebase", id, base] => {
            let mut log = open(id)?;
            operator_admission(&mut log, "rebase")?;
            rebase(&mut log, base)
        }
        ["report", id] => document(&open(id)?, "run_report"),
        [
            "show",
            id,
            kind @ ("intake"
            | "plan"
            | "plan_checks"
            | "conventions"
            | "reproduction"
            | "intent"
            | "conflicting_test"
            | "missing_information"
            | "review_feedback"
            | "policy_decision"),
        ] => document(&open(id)?, kind),
        ["plan-schema"] => serde_json::from_str(CHANGE_PLAN_SCHEMA).map_err(string_error),
        ["eval", "--intent"] => intent::evidence(),
        ["eval", "--out", out] => change_eval::eval(Path::new(out)),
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
            operator_admission(&mut log, "approve_plan")?;
            budget::observe_cancel(&mut log)?;
            log.transition(Event::PlanApproved, "operator approved plan")
                .map_err(string_error)?;
            prepare(&mut log)
        }
        ["approve-proposal", id] => review::approve_proposal(&mut open(id)?),
        ["review", id, decision, rest @ ..] if rest.len() <= 1 => review::record(
            &mut open(id)?,
            decision,
            rest.first().map(|file| review::Feedback::Text(file)),
        ),
        ["review", id, "revise", "--comments", file] => {
            review::record(&mut open(id)?, "revise", Some(review::Feedback::Comments(file)))
        }
        ["ci-result", id, file] => {
            let mut log = open(id)?;
            let mut result: ResultEvent = input(file)?;
            operator_admission(&mut log, "ci_result")?;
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

#[cfg(test)]
mod background_tests {
    use super::*;

    #[test]
    fn background_plans_name_exact_paths_inside_the_category() {
        let run = BackgroundRun {
            base: "base".into(),
            autonomy: Autonomy::A3,
            paths: vec!["docs/**".into(), "README.md".into()],
            model: "local".into(),
        };
        let ok = |paths: &[&str]| {
            background_plan_paths(&run, &paths.iter().map(|p| p.to_string()).collect::<Vec<_>>())
        };
        assert!(ok(&["README.md", "docs/guide/setup.md"]).is_ok());
        for refused in [
            "docs/*.md",          // a glob, not an exact path
            "src/main.rs",        // outside the category
            "docs/../src/lib.rs", // traversal
            "/etc/passwd",        // absolute
            "README.md.bak",      // a near miss
        ] {
            assert!(ok(&["README.md", refused]).is_err(), "{refused}");
        }
    }
}
