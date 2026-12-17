//! BP-52 operator commands, provider ingress, and the managed executor.

mod worker;

use crate::{policy_gate, propose_cmd, run_cmd};
use axum::{
    Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path as Params, State as App},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use cerag_core::budget::Autonomy;
use cerag_git::Repo;
use cerag_server::background::{
    self, CampaignSpec, Job, Limits, Result, State, Target, Threshold, intake, store::Store,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

const USAGE: &str = "usage: cerag background serve|worker CONFIG.json
       cerag background create CONFIG.json TENANT CAMPAIGN.json
       cerag background sample|halt|status CONFIG.json TENANT CAMPAIGN
       cerag background issue CONFIG.json TENANT OWNER/REPO NUMBER
       cerag background evidence CONFIG.json TENANT RUN
       cerag background approve CONFIG.json TENANT CAMPAIGN SAMPLE_DIGEST
       cerag background disposition CONFIG.json TENANT RUN reject|withdraw";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    listen: String,
    public_url: String,
    postgres_env: String,
    model_url: String,
    model: String,
    production: bool,
    tenants: BTreeMap<String, Tenant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Tenant {
    github_secret_env: String,
    slack_secret_env: String,
    github: BTreeMap<String, BTreeMap<String, String>>,
    slack: BTreeMap<String, BTreeMap<String, String>>,
    repositories: BTreeMap<String, Repository>,
    concurrency: usize,
    open_per_team: usize,
    #[serde(default = "default_open_per_reviewer")]
    open_per_reviewer: usize,
    drafts_per_hour: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Repository {
    checkout: PathBuf,
    branch: String,
    team: String,
    writers: BTreeSet<String>,
    categories: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    require_plan_approval: bool,
    #[serde(default)]
    require_proposal_approval: bool,
    #[serde(default)]
    ci: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {
    passed: bool,
    reference: String,
    approved_by: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewCampaign {
    category: String,
    task: String,
    repositories: Vec<String>,
    sample: BTreeSet<String>,
    failure: Threshold,
    rejection: Threshold,
    priority: i32,
    budget: u32,
}

struct Service {
    config: Config,
    store: Store,
}

fn default_open_per_reviewer() -> usize {
    2
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn input<T: for<'de> Deserialize<'de>>(path: impl AsRef<Path>) -> Result<T> {
    serde_json::from_slice(&std::fs::read(path).map_err(error)?).map_err(error)
}

fn now() -> Result<i64> {
    i64::try_from(policy_gate::now()?).map_err(error)
}

fn env(name: &str) -> Result<String> {
    std::env::var(name)
        .ok()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| format!("missing {name}"))
}

fn home() -> PathBuf {
    cerag_daemon::paths::home()
}

impl Tenant {
    fn limits(&self) -> Limits {
        Limits {
            concurrent: self.concurrency,
            open_per_team: self.open_per_team,
            open_per_reviewer: self.open_per_reviewer,
            drafts_per_hour: self.drafts_per_hour,
        }
    }

    fn repository(&self, name: &str, actor: &str) -> Result<&Repository> {
        self.repositories
            .get(name)
            .filter(|r| r.writers.contains(actor))
            .ok_or_else(|| "repository unavailable to requester".into())
    }
}

impl Service {
    fn load(path: &str) -> Result<Self> {
        let config: Config = input(path)?;
        validate(&config)?;
        let store = Store::connect(env(&config.postgres_env)?)?;
        Ok(Self { config, store })
    }
}

/// Reject configurations without positive quotas, scoped categories or a trusted public URL.
fn validate(config: &Config) -> Result<()> {
    if config.tenants.is_empty()
        || config.tenants.values().any(|t| {
            t.concurrency == 0
                || t.open_per_team == 0
                || t.open_per_reviewer == 0
                || t.drafts_per_hour == 0
                || t.repositories
                    .values()
                    .any(|r| r.team.is_empty() || r.categories.values().any(Vec::is_empty))
        })
    {
        return Err("background configuration requires positive quotas and scoped task categories".into());
    }
    if !(config.public_url.starts_with("https://")
        || !config.production && config.public_url.starts_with("http://127.0.0.1:"))
        || config
            .public_url
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b"<>&\"'".contains(&b))
    {
        return Err("use a trusted HTTPS background service URL".into());
    }
    Ok(())
}

impl Service {
    fn gate(&self) -> Result<()> {
        if self.config.production {
            let release: Release = input(home().join("policy/bp51-release.json"))
                .map_err(|_| "recorded BP-51 release approval required")?;
            if !release.passed || release.reference.trim().is_empty() || release.approved_by.trim().is_empty()
            {
                return Err("recorded BP-51 release approval required".into());
            }
        }
        Ok(())
    }

    fn tenant(&self, tenant: &str) -> Result<&Tenant> {
        self.config
            .tenants
            .get(tenant)
            .ok_or_else(|| "unknown background tenant".into())
    }

    fn target(
        &self,
        tenant: &str,
        actor: &str,
        repository: &str,
        category: &str,
        autonomy: Autonomy,
    ) -> Result<Target> {
        self.gate()?;
        let settings = self.tenant(tenant)?.repository(repository, actor)?;
        if !settings.categories.contains_key(category) {
            return Err("task category is unavailable for this repository".into());
        }
        let labeled = cerag_core::trust::Labeled::system(repository.to_owned());
        cerag_policy::flow::repository(&labeled)?;
        if repository != repository.to_ascii_lowercase() {
            return Err("repository name must be canonical".into());
        }
        cerag_policy::flow::base_branch(&cerag_core::trust::Labeled::system(settings.branch.clone()))?;
        let repo = Repo::open(&settings.checkout).map_err(error)?;
        if policy_gate::write_disabled(&home(), tenant, repository)?
            || policy_gate::write_disabled(&home(), tenant, &repo.path().to_string_lossy())?
        {
            return Err("repository or tenant write switch is active".into());
        }
        propose_cmd::background_category(&home(), repository, category)?;
        let base = repo
            .resolve(&format!("refs/heads/{}", settings.branch))
            .map_err(error)?;
        let tree = repo.ls_tree(&base).map_err(error)?;
        let config = tree
            .iter()
            .find(|entry| entry.path == ".cerag.yaml" && matches!(entry.kind, cerag_git::EntryKind::File))
            .ok_or("pinned repository has no regular .cerag.yaml")?;
        let data = repo.read_blob(&config.oid, 65_536).map_err(error)?;
        let policy = cerag_core::config::parse_yaml(std::str::from_utf8(&data).map_err(error)?)
            .map_err(error)?
            .change;
        if !policy.enabled
            || policy.autonomy < autonomy
            || !policy.allowed_task_categories.iter().any(|name| name == category)
        {
            return Err("repository does not permit this autonomy level and task category".into());
        }
        Ok(Target {
            repository: repository.into(),
            base,
            team: settings.team.to_ascii_lowercase(),
        })
    }

    fn submit(
        &self,
        tenant: &str,
        request: intake::Request,
        identity: &BTreeMap<String, String>,
    ) -> Result<String> {
        let actor = identity
            .get(&request.identity)
            .ok_or("unmapped provider identity")?;
        self.gate()?;
        self.tenant(tenant)?.repository(&request.repository, actor)?;
        if let Some(id) = self.store.read(tenant)?.receipt(&request.source) {
            return Ok(id.into());
        }
        let target = self.target(
            tenant,
            actor,
            &request.repository,
            &request.category,
            Autonomy::A3,
        )?;
        let mut job = Job::new(
            background::identifier()?,
            actor.clone(),
            target,
            cerag_sandbox::output::redact(&request.task),
            request.category,
            now()?,
        );
        job.issue = request.issue;
        self.store
            .write(tenant, |queue| Ok(queue.enqueue(request.source, job)))
    }

    fn campaign(&self, tenant: &str, id: &str, actor: &str) -> Result<Value> {
        let config = self.tenant(tenant)?;
        let queue = self.store.read(tenant)?;
        let campaign = queue
            .campaigns
            .get(id)
            .filter(|c| c.owner == actor)
            .ok_or("campaign unavailable to caller")?;
        let moment = now()?;
        let active_slots = queue
            .jobs
            .values()
            .filter(|job| job.lease.is_some() && job.work() == Some(background::Work::Execute))
            .count();
        let jobs = queue.jobs.values().filter(|j| j.campaign.as_deref() == Some(id)
            && config.repository(&j.target.repository, actor).is_ok())
            .map(|job| json!({"run":job.id,"repository":job.target.repository,
                "sample":job.sample,"state":job.state,"reason":job.reason,"ready_at":job.ready,
                "retries":job.retries,"active":job.lease.is_some(),"evidence":job.evidence,
                "queue_age":moment.saturating_sub(job.ready).max(0),
                "draft":job.draft.map(|number| format!("https://github.com/{}/pull/{number}",job.target.repository))}))
            .collect::<Vec<_>>();
        Ok(
            json!({"id":id,"owner":campaign.owner,"state":campaign.state,"sample_digest":campaign.sample_digest,
            "approved_digest":campaign.approved_digest,"halt_reason":campaign.halt_reason,
            "failure_threshold":campaign.spec.failure,"rejection_threshold":campaign.spec.rejection,
            "outcomes":queue.outcomes(id),"jobs":jobs,"active_slots":active_slots,"tenant_limit":config.concurrency}),
        )
    }
}

fn header<'a>(headers: &'a HeaderMap, key: &str) -> Result<&'a str> {
    headers
        .get(key)
        .and_then(|value| value.to_str().ok())
        .ok_or_else(|| format!("missing {key}"))
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(f).await.map_err(error)?
}

async fn webhook(
    App(service): App<Arc<Service>>,
    Params((tenant, provider)): Params<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let slack = provider == "slack";
    let intake = blocking(move || {
        let settings = service.tenant(&tenant)?;
        let (scope, request) = match provider.as_str() {
            "github" => {
                let command = intake::github(
                    &body,
                    header(&headers, "x-hub-signature-256")?,
                    header(&headers, "x-github-event")?,
                    &env(&settings.github_secret_env)?,
                )?;
                let Some(command) = command else { return Ok(None) };
                command
            }
            "slack" => intake::slack(
                &body,
                header(&headers, "x-slack-signature")?,
                header(&headers, "x-slack-request-timestamp")?,
                now()?,
                &env(&settings.slack_secret_env)?,
            )?,
            _ => return Err("unknown background provider".into()),
        };
        let scopes = if provider == "slack" {
            &settings.slack
        } else {
            &settings.github
        };
        let identities = scopes.get(&scope).ok_or("unconfigured provider installation")?;
        let run = service.submit(&tenant, request, identities)?;
        let url = format!(
            "{}/runs/{tenant}/{run}",
            service.config.public_url.trim_end_matches('/')
        );
        Ok(Some((run, url)))
    });
    let result = if slack {
        match tokio::time::timeout(std::time::Duration::from_millis(2600), intake).await {
            Ok(result) => result,
            Err(_) => {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "CERAG intake is still processing",
                )
                    .into_response();
            }
        }
    } else {
        intake.await
    };
    match result {
        Ok(Some((_, url))) if slack => {
            axum::Json(json!({"response_type":"ephemeral","text":format!("CERAG run: {url}")}))
                .into_response()
        }
        Ok(Some((run, url))) => {
            (StatusCode::ACCEPTED, axum::Json(json!({"run":run,"url":url}))).into_response()
        }
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        // Do not expose identities, policy details, request content, or database information.
        Err(_) => (StatusCode::FORBIDDEN, "CERAG did not accept this request").into_response(),
    }
}

fn render(value: Value) -> Html<String> {
    let escaped = serde_json::to_string_pretty(&value)
        .unwrap_or_default()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Html(format!(
        "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer>        <title>CERAG background work</title><h1>CERAG background work</h1><pre>{escaped}</pre>"
    ))
}

async fn run_status(
    App(service): App<Arc<Service>>,
    Params((tenant, id)): Params<(String, String)>,
) -> Response {
    let data = blocking(move || {
        service.tenant(&tenant)?;
        let queue = service.store.read(&tenant)?;
        let run = queue
            .jobs
            .get(&id)
            .filter(|j| j.campaign.is_none())
            .ok_or("run unavailable")?;
        Ok(json!({"id":run.id,"state":run.state,"active":run.lease.is_some(),
            "reason":match run.state {
                State::Waiting => Some("Human approval is required"),
                State::Blocked => Some("Repository policy, inputs, or verification blocked the run"),
                State::Failed => Some("Execution or verification failed"),
                State::Cancelled => Some("The run was cancelled"),
                State::NoChange => Some("The managed workspace has no changes"),
                State::Closed => Some("The draft is closed and awaits a disposition"),
                State::Unresolved => Some("GitHub publication requires reconciliation"),
                _ => None,
            },
            "draft":run.draft.map(|n| format!("https://github.com/{}/pull/{n}",run.target.repository))}))
    })
    .await;
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        data.map_or_else(
            |_| StatusCode::NOT_FOUND.into_response(),
            |data| render(data).into_response(),
        ),
    )
        .into_response()
}

fn html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn dashboard(tenant: &str, value: &Value) -> Html<String> {
    let text = |item: &Value| html(item.as_str().unwrap_or("—"));
    let mut output = format!(
        "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer>        <title>CERAG campaign</title><style>body{{font:1rem system-ui;margin:2rem}}        table{{border-collapse:collapse}}td,th{{border-bottom:1px solid #aaa;text-align:left;padding:.5rem}}        code{{overflow-wrap:anywhere}}</style><h1>Campaign {}</h1>        <p>Owner {} · Status {}</p><p>{}</p>        <p>Active tenant compute slots {} of {} · Execution failures {} of {} · Review rejections {} of {}</p>        <p>Sample <code>{}</code></p><p>Approved <code>{}</code></p>        <table><thead><tr><th>Repository</th><th>Sample</th><th>Status</th><th>Queue age (s)</th><th>Retries</th><th>Details</th><th>Evidence</th><th>Draft</th></tr></thead><tbody>",
        text(&value["id"]),
        text(&value["owner"]),
        text(&value["state"]),
        text(&value["halt_reason"]),
        value["active_slots"],
        value["tenant_limit"],
        value["outcomes"]["failures"],
        value["outcomes"]["executed"],
        value["outcomes"]["rejections"],
        value["outcomes"]["reviewed"],
        text(&value["sample_digest"]),
        text(&value["approved_digest"]),
    );
    for row in value["jobs"].as_array().into_iter().flatten() {
        use std::fmt::Write;
        let evidence = if row["evidence"].is_string() {
            format!(
                "<a href=\"/evidence/{}/{}\">Report</a>",
                html(tenant),
                text(&row["run"])
            )
        } else {
            "—".into()
        };
        let draft = row["draft"].as_str().map_or_else(
            || "—".into(),
            |url| format!("<a href=\"{}\">GitHub draft</a>", html(url)),
        );
        let _ = write!(
            output,
            "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{evidence}</td><td>{draft}</td></tr>",
            text(&row["repository"]),
            if row["sample"] == true { "Yes" } else { "No" },
            text(&row["state"]),
            row["queue_age"],
            row["retries"],
            text(&row["reason"])
        );
    }
    output.push_str("</tbody></table>");
    Html(output)
}

async fn evidence(
    App(service): App<Arc<Service>>,
    Params((tenant, id)): Params<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let data = blocking(move || {
        let token = header(&headers, "authorization")?
            .strip_prefix("Bearer ")
            .ok_or("missing bearer token")?;
        let operator = policy_gate::operator_token(&home(), token)?;
        let queue = service.store.read(&tenant)?;
        let job = queue
            .jobs
            .get(&id)
            .filter(|job| job.requester == operator.login)
            .ok_or("run unavailable")?;
        service
            .tenant(&tenant)?
            .repository(&job.target.repository, &operator.login)?;
        run_cmd::document(&run_cmd::open(&id)?, "background_evidence")
    })
    .await;
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        data.map_or_else(
            |_| StatusCode::NOT_FOUND.into_response(),
            |data| render(data).into_response(),
        ),
    )
        .into_response()
}

async fn campaign_status(
    App(service): App<Arc<Service>>,
    Params((tenant, id)): Params<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let dashboard_tenant = tenant.clone();
    let data = blocking(move || {
        let token = header(&headers, "authorization")?
            .strip_prefix("Bearer ")
            .ok_or("missing bearer token")?;
        let operator = policy_gate::operator_token(&home(), token)?;
        service.campaign(&tenant, &id, &operator.login)
    })
    .await;
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        data.map_or_else(
            |_| StatusCode::NOT_FOUND.into_response(),
            |data| dashboard(&dashboard_tenant, &data).into_response(),
        ),
    )
        .into_response()
}

fn serve(service: Arc<Service>) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(error)?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind(&service.config.listen)
            .await
            .map_err(error)?;
        let router = Router::new()
            .route("/intake/{tenant}/{provider}", post(webhook))
            .route("/runs/{tenant}/{id}", get(run_status))
            .route("/campaigns/{tenant}/{id}", get(campaign_status))
            .route("/evidence/{tenant}/{id}", get(evidence))
            .layer(DefaultBodyLimit::max(512 * 1024))
            .with_state(service);
        axum::serve(listener, router).await.map_err(error)
    })
}

fn manage(service: &Service, action: &str, tenant: &str, args: &[&str]) -> Result<Value> {
    let actor = policy_gate::operator(&home())?.login;
    let settings = service.tenant(tenant)?;
    match (action, args) {
        ("create", [path]) => {
            let request: NewCampaign = input(path)?;
            if request.task.len() > 16_384 || request.repositories.len() > 512 {
                return Err("campaign scope or task exceeds its supported size".into());
            }
            let targets = request
                .repositories
                .iter()
                .map(|repo| service.target(tenant, &actor, repo, &request.category, Autonomy::A4))
                .collect::<Result<Vec<_>>>()?;
            let id = background::identifier()?;
            let spec = CampaignSpec {
                category: request.category,
                task: cerag_sandbox::output::redact(&request.task),
                targets,
                sample: request.sample,
                failure: request.failure,
                rejection: request.rejection,
                priority: request.priority,
                budget: request.budget,
            };
            service
                .store
                .write(tenant, |queue| queue.create(id.clone(), actor, spec))?;
            Ok(json!({"campaign":id}))
        }
        ("sample", [id]) => {
            service.gate()?;
            service
                .store
                .write(tenant, |queue| queue.sample(id, &actor, now()?))?;
            service.campaign(tenant, id, &actor)
        }
        ("approve", [id, digest]) => {
            service.gate()?;
            service
                .store
                .write(tenant, |queue| queue.approve(id, &actor, digest, now()?))?;
            service.campaign(tenant, id, &actor)
        }
        ("halt", [id]) => {
            service.store.write(tenant, |queue| queue.halt(id, &actor))?;
            service.campaign(tenant, id, &actor)
        }
        ("status", [id]) => service.campaign(tenant, id, &actor),
        ("issue", [repo, number]) => {
            settings.repository(repo, &actor)?;
            let issue: u64 = number.parse().map_err(error)?;
            let queue = service.store.read(tenant)?;
            let runs = queue.jobs.values().filter(|job| job.requester == actor
                && job.target.repository == *repo && job.issue == Some(issue))
                .map(|job| json!({"id":job.id,"state":job.state,"reason":job.reason,
                    "url":format!("{}/runs/{tenant}/{}", service.config.public_url.trim_end_matches('/'), job.id)}))
                .collect::<Vec<_>>();
            Ok(json!({"issue":issue,"runs":runs}))
        }
        ("evidence", [id]) => {
            let queue = service.store.read(tenant)?;
            let job = queue
                .jobs
                .get(*id)
                .filter(|job| job.requester == actor)
                .ok_or("run unavailable")?;
            settings.repository(&job.target.repository, &actor)?;
            run_cmd::document(&run_cmd::open(id)?, "background_evidence")
        }
        ("disposition", [id, action @ ("reject" | "withdraw")]) => service.store.write(tenant, |queue| {
            let job = queue
                .jobs
                .get_mut(*id)
                .filter(|j| j.requester == actor && j.state == State::Closed)
                .ok_or("closed draft unavailable to caller")?;
            settings.repository(&job.target.repository, &actor)?;
            if *action == "reject"
                && run_cmd::open(id)?.run().stop() != Some(&cerag_agent::run::Stop::Rejected)
            {
                return Err("record the authenticated reviewer rejection in the managed run first".into());
            }
            job.record(
                if *action == "reject" {
                    State::Rejected
                } else {
                    State::Withdrawn
                },
                Some(format!("recorded by {actor}")),
                now()?,
            );
            if let Some(campaign) = job.campaign.clone() {
                queue.refresh(&campaign)?;
            }
            Ok(json!({"run":id,"disposition":action}))
        }),
        _ => Err(USAGE.into()),
    }
}

pub(crate) fn command(args: &[&str]) -> ExitCode {
    let result = match args {
        ["serve", path] => Service::load(path)
            .and_then(|s| serve(Arc::new(s)))
            .map(|_| Value::Null),
        ["worker", path] => Service::load(path)
            .and_then(|s| worker::run(Arc::new(s)))
            .map(|_| Value::Null),
        [action, path, tenant, rest @ ..] => {
            Service::load(path).and_then(|s| manage(&s, action, tenant, rest))
        }
        _ => Err(USAGE.into()),
    };
    match result {
        Ok(value) => {
            println!("{value:#}");
            ExitCode::SUCCESS
        }
        Err(e) => crate::index_cmd::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(public_url: &str, production: bool) -> Config {
        serde_json::from_value(json!({
            "listen": "127.0.0.1:0", "public_url": public_url, "postgres_env": "UNUSED",
            "model_url": "http://127.0.0.1:1", "model": "local", "production": production,
            "tenants": {"staging": {
                "github_secret_env": "G", "slack_secret_env": "S", "github": {}, "slack": {},
                "concurrency": 2, "open_per_team": 2, "drafts_per_hour": 4,
                "repositories": {"acme/app": {"checkout": "/tmp/app", "branch": "main", "team": "docs",
                    "writers": ["maintainer"], "categories": {"docs": ["docs/**"]}}}}}
        }))
        .unwrap()
    }

    #[test]
    fn configuration_needs_quotas_scoped_categories_and_a_trusted_url() {
        assert!(validate(&config("https://cerag.example.org", true)).is_ok());
        assert!(validate(&config("http://127.0.0.1:8082", false)).is_ok());
        for (url, production) in [
            ("http://127.0.0.1:8082", true),
            ("http://cerag.example.org", false),
            ("https://cerag.example.org/\"><script>", true),
        ] {
            assert!(validate(&config(url, production)).is_err(), "{url}");
        }
        let mut zero = config("https://cerag.example.org", true);
        zero.tenants.get_mut("staging").unwrap().open_per_team = 0;
        assert!(validate(&zero).is_err());
        let mut unscoped = config("https://cerag.example.org", true);
        unscoped
            .tenants
            .get_mut("staging")
            .unwrap()
            .repositories
            .get_mut("acme/app")
            .unwrap()
            .categories
            .insert("tests".into(), Vec::new());
        assert!(validate(&unscoped).is_err());
        assert!(
            serde_json::from_value::<Config>(json!({"unknown": true})).is_err(),
            "unknown keys are refused"
        );
    }

    #[test]
    fn repositories_are_available_only_to_listed_writers() {
        let config = config("https://cerag.example.org", true);
        let tenant = &config.tenants["staging"];
        assert!(tenant.repository("acme/app", "maintainer").is_ok());
        assert!(tenant.repository("acme/app", "someone-else").is_err());
        assert!(tenant.repository("acme/other", "maintainer").is_err());
    }

    #[test]
    fn the_dashboard_escapes_every_field() {
        let hostile = "<img src=x onerror=alert(1)>";
        let page = dashboard(
            "staging\"><b>",
            &json!({"id": hostile, "owner": hostile, "state": "active", "halt_reason": hostile,
                "active_slots": 0, "tenant_limit": 2, "outcomes": {"failures":0,"executed":0,"rejections":0,"reviewed":0},
                "sample_digest": hostile, "approved_digest": null,
                "jobs": [{"run": hostile, "repository": hostile, "sample": false, "state": hostile,
                    "queue_age": 0, "retries": 0, "reason": hostile, "evidence": "digest",
                    "draft": "https://github.com/acme/app/pull/1\"><script>"}]}),
        )
        .0;
        assert!(!page.contains("<img"), "{page}");
        assert!(!page.contains("<script"), "{page}");
        assert!(!page.contains("<b>"), "{page}");
        let status = render(json!({"reason": hostile})).0;
        assert!(!status.contains("<img"), "{status}");
    }
}
