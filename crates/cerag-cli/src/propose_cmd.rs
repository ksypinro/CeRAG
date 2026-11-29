//! Control-plane publication of locally queued, verified proposals.

use crate::policy_gate::{self, Action, Caller, Resource};
use crate::run_cmd::{artifact, checkpoint, document, review::owners};
use cerag_agent::record::{Entry, Journal};
use cerag_agent::run::{Candidate, State};
use cerag_authz::broker::{Credential, ProposerBroker};
use cerag_connectors::http::{Client, HttpError};
use cerag_core::trust::{Labeled, SourceKind, SourceRef, TrustClass};
use cerag_git::{Repo, git_command};
use cerag_policy::flow::{self, Field};
use cerag_verify::attest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const MAX_AGE_SECONDS: u64 = 24 * 60 * 60;
const USAGE: &str = "usage: cerag propose drill RUN --repo OWNER/NAME --host github | --host fake --bare DIR";

fn err(error: impl std::fmt::Display) -> String {
    error.to_string()
}

struct Verified {
    repository: String,
    base_branch: String,
    branch: String,
    base: String,
    patch: String,
    signed_at: u64,
    title: String,
    body: String,
    users: Vec<String>,
    teams: Vec<String>,
}

fn verified(log: &Journal, home: &Path, repository: &str, now: u64) -> Result<Verified, String> {
    let manifest = log.manifest();
    let seal = document(log, "seal")?;
    let proposal = document(log, "proposal")?;
    let candidate = log.run().candidate().ok_or("missing verified candidate")?;
    if !matches!(log.run().state(), State::AwaitHumanReview | State::AwaitCi)
        || seal["candidate"] != json!(candidate)
        || proposal["candidate"] != json!(candidate)
        || Journal::cancel_requested(log.dir())
    {
        return Err("current verified proposal required".into());
    }
    let (_, patch) = checkpoint(log).ok_or("missing proposal checkpoint")?;
    let patch = String::from_utf8(log.load(patch).map_err(err)?).map_err(err)?;
    if Candidate::new(&candidate.base, &patch) != *candidate {
        return Err("candidate patch differs from the queued proposal".into());
    }
    let report_blob = log
        .entries()
        .iter()
        .rev()
        .find_map(|entry| match entry {
            Entry::Artifact { kind, content }
                if kind == "signed_report" && seal["report"] == content.digest() =>
            {
                Some(content)
            }
            _ => None,
        })
        .ok_or("missing signed report")?;
    let bytes = log.load(report_blob).map_err(err)?;
    let envelope = serde_json::from_value(seal["attestation"].clone()).map_err(err)?;
    let key = std::fs::read_to_string(home.join("keys/attestation.pub.pem")).map_err(err)?;
    let key = attest::raw_from_pem(&key).ok_or("invalid control-plane attestation key")?;
    let statement = attest::verify(&envelope, &key, patch.as_bytes()).map_err(err)?;
    let claims = &statement["predicate"];
    let binding = &claims["proposal_context"];
    let signed_at = binding["prepared_at"]
        .as_u64()
        .ok_or("missing signed proposal time")?;
    let plan = document(log, "plan")?;
    if statement["_type"] != "https://in-toto.io/Statement/v1"
        || statement["predicateType"] != attest::PREDICATE_TYPE
        || claims["base_commit"] != candidate.base
        || claims["verdict"] != "pass"
        || claims["run_id"] != manifest.id
        || claims["report_sha256"] != attest::sha256(&bytes)
        || binding["plan_sha256"] != attest::sha256(plan.to_string().as_bytes())
        || binding["tenant"] != manifest.scope
        || binding["repository"] != repository
        || binding["target"] != manifest.target
        || now.checked_sub(signed_at).is_none_or(|age| age > MAX_AGE_SECONDS)
    {
        return Err("attestation is stale, failed, or does not cover this proposal target".into());
    }
    let report: Value = serde_json::from_slice(&bytes).map_err(err)?;
    let repo = Repo::open(&manifest.repository).map_err(err)?;
    let target = Labeled::system(manifest.target.clone());
    let base_branch = flow::base_branch(&target)?.to_owned();
    let run_id = Labeled::system(manifest.id.clone());
    let branch = flow::proposal_branch(&run_id)?;
    if repo.resolve(&format!("refs/heads/{base_branch}")).map_err(err)? != candidate.base {
        return Err("local proposal target moved; verify the new base".into());
    }
    let owners = owners(&repo, &candidate.base, &patch)?;
    let (users, teams) = reviewers(repository, &owners)?;
    let trace = trace_link(home, &manifest.id)?;
    let body = draft_body(
        log,
        &plan,
        &report,
        binding["elevated_review"] == true,
        repository,
        trace.as_deref(),
    );
    if body.len() > 64_000 {
        return Err("proposal description exceeds host body limit".into());
    }
    Ok(Verified {
        repository: repository.into(),
        base_branch,
        branch,
        base: candidate.base.clone(),
        patch,
        signed_at,
        title: format!("CERAG proposal {}", manifest.id),
        body,
        users,
        teams,
    })
}

fn reviewers(repository: &str, owners: &[BTreeSet<String>]) -> Result<(Vec<String>, Vec<String>), String> {
    let organization = repository.split_once('/').ok_or("missing repository owner")?.0;
    let mut users = BTreeSet::new();
    let mut teams = BTreeSet::new();
    let valid = |name: &str| {
        !name.is_empty()
            && name.len() <= 100
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    };
    if owners.is_empty() {
        return Err("proposal has no owned paths".into());
    }
    for group in owners {
        let mut has_reviewer = false;
        for owner in group {
            let Some(owner) = owner.strip_prefix('@') else {
                continue;
            };
            if let Some((org, team)) = owner.split_once('/') {
                if org.eq_ignore_ascii_case(organization) && valid(team) {
                    teams.insert(team.to_owned());
                    has_reviewer = true;
                }
            } else if valid(owner) {
                users.insert(owner.to_owned());
                has_reviewer = true;
            }
        }
        if !has_reviewer {
            return Err("every changed path requires at least one assignable code owner".into());
        }
    }
    Ok((users.into_iter().collect(), teams.into_iter().collect()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TraceUrl {
    base: String,
    hosts: Vec<String>,
}

fn trace_link(home: &Path, run: &str) -> Result<Option<String>, String> {
    let data = match std::fs::read(home.join("policy/trace-url.json")) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("cannot read trace URL configuration".into()),
    };
    let config: TraceUrl = serde_json::from_slice(&data).map_err(|_| "invalid trace URL configuration")?;
    let url = Labeled::system(format!("{}/{run}", config.base.trim_end_matches('/')));
    let hosts = config.hosts.iter().map(String::as_str).collect::<Vec<_>>();
    flow::link(&url, &hosts).map(|url| Some(url.to_owned()))
}

fn draft_body(
    log: &Journal,
    plan: &Value,
    report: &Value,
    elevated: bool,
    repository: &str,
    trace_url: Option<&str>,
) -> String {
    let manifest = log.manifest();
    let render = |text: &str| {
        flow::markdown(&Labeled::new(
            cerag_sandbox::output::redact(text),
            TrustClass::External,
            SourceRef::new(SourceKind::Artifact, "run proposal"),
        ))
    };
    let render_value = |value: &Value| render(&serde_json::to_string_pretty(value).unwrap_or_default());
    let gates = report["gates"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|gate| {
            format!(
                "- {} {} {}",
                render_value(&gate["gate"]),
                render_value(&gate["status"]),
                render(gate["summary"].as_str().unwrap_or_default())
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let citations = ["edits", "tests"]
        .into_iter()
        .flat_map(|section| plan[section].as_array().into_iter().flatten())
        .flat_map(|item| item["citations"].as_array().into_iter().flatten())
        .filter_map(Value::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(render)
        .collect::<Vec<_>>()
        .join("<br>\n");
    let labels = if elevated {
        "**Elevated review required.**\n\n"
    } else {
        ""
    };
    let trace = format!("runs/{}/run.jsonl", manifest.id);
    let trace_link = trace_url.map_or_else(String::new, |url| format!("\n[Run trace]({url})"));
    let patch_link = Labeled::system(format!(
        "https://github.com/{repository}/tree/cerag/{}",
        manifest.id
    ));
    let reference = flow::link(&patch_link, &["github.com"])
        .map_or_else(|_| String::new(), |url| format!("\n[Proposed branch]({url})"));
    format!(
        "## Description\n\n{}\n\n{labels}## Plan\n\n{}\n\n## Review flags\n\n{}\n\n## Verification\n\nVerdict passed.\n\n{gates}\n\n\
         ## Uncertainty\n\n{}\n\n## Advisory injection detections\n\n{}\n\n## Citations\n\n{citations}\n\n\
         ## Similar code left unchanged\n\n{}\n\n## Run\n\nID {}\n\nTrace reference {}{trace_link}{reference}\n",
        render(&manifest.task),
        render_value(plan),
        render_value(&report["review_flags"]),
        render_value(&report["advanced"]["not_verified"]),
        render_value(&report["injection_detections"]),
        render_value(&report["duplicates"]),
        render(&manifest.id),
        render(&trace)
    )
}

fn output(mut command: Command) -> Result<String, String> {
    let result = command.output().map_err(|_| "Git spawn failed")?;
    if !result.status.success() {
        return Err("Git command failed".into());
    }
    String::from_utf8(result.stdout).map_err(err)
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let exe = Labeled::system("git".to_owned());
    flow::trusted(&exe, Field::HostCommand)?;
    let mut command = git_command(Some(dir));
    command
        .args(args)
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_CONFIG_COUNT", "0");
    output(command)
}

fn materialize(dir: &Path, repo: &Path, proposal: &Verified, run: &str) -> Result<String, String> {
    git(dir, &["init", "--quiet", "--bare", "--template="])?;
    let repo = repo.to_str().ok_or("repository path is not valid UTF-8")?;
    git(
        dir,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--end-of-options",
            repo,
            &proposal.base,
        ],
    )?;
    git(dir, &["read-tree", &proposal.base])?;
    let path = dir.join("change.patch");
    std::fs::write(&path, &proposal.patch).map_err(err)?;
    git(
        dir,
        &[
            "apply",
            "--cached",
            "--binary",
            "--whitespace=nowarn",
            "--",
            "change.patch",
        ],
    )?;
    let stat = git(
        dir,
        &[
            "diff",
            "--cached",
            "--numstat",
            "--no-renames",
            "-z",
            &proposal.base,
            "--",
        ],
    )?;
    enforce_size(&stat)?;
    let tree = git(dir, &["write-tree"])?;
    let mut command = git_command(Some(dir));
    let date = format!("@{} +0000", proposal.signed_at);
    command
        .args([
            "commit-tree",
            tree.trim(),
            "-p",
            &proposal.base,
            "-m",
            &format!("{}\n\nCERAG-Run: {run}\nAgent-Authored: CERAG", proposal.title),
        ])
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_CONFIG_COUNT", "0")
        .env("GIT_AUTHOR_NAME", "CERAG")
        .env("GIT_AUTHOR_EMAIL", "cerag@users.noreply.github.com")
        .env("GIT_COMMITTER_NAME", "CERAG")
        .env("GIT_COMMITTER_EMAIL", "cerag@users.noreply.github.com")
        .env("GIT_AUTHOR_DATE", &date)
        .env("GIT_COMMITTER_DATE", &date);
    Ok(output(command)?.trim().into())
}

fn enforce_size(stat: &str) -> Result<(), String> {
    let mut files = 0_usize;
    let mut lines = 0_usize;
    for entry in stat.split_terminator('\0') {
        let mut fields = entry.splitn(3, '\t');
        let added = fields.next().and_then(|n| n.parse::<usize>().ok());
        let removed = fields.next().and_then(|n| n.parse::<usize>().ok());
        let (Some(added), Some(removed), Some(path)) = (added, removed, fields.next()) else {
            return Err("binary or invalid proposal diff".into());
        };
        cerag_git::check_path(path).map_err(|_| "unsafe proposal path")?;
        files += 1;
        lines = lines.saturating_add(added).saturating_add(removed);
    }
    if files == 0 || files > 20 || lines > 400 {
        return Err("proposal exceeds size limits or has no changes".into());
    }
    Ok(())
}

trait Host {
    fn label(&self) -> &'static str;
    fn base(&self, proposal: &Verified) -> Result<String, String>;
    fn push(&self, dir: &Path, proposal: &Verified, commit: &str, prior: &str) -> Result<(), String>;
    fn draft(
        &mut self,
        proposal: &Verified,
        commit: &str,
        authorize: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<u64, String>;
    fn label_draft(&mut self, proposal: &Verified, number: u64) -> Result<(), String>;
    fn reviewers(&mut self, proposal: &Verified, number: u64) -> Result<(), String>;
}

fn push(
    dir: &Path,
    destination: &str,
    branch: &str,
    commit: &str,
    prior: &str,
    credential: Option<&str>,
) -> Result<(), String> {
    let reference = format!("refs/heads/{branch}");
    let mut command = git_command(Some(dir));
    command
        .args([
            "-c",
            "http.followRedirects=false",
            "-c",
            "push.followTags=false",
            "push",
            "--porcelain",
            "--no-verify",
            "--recurse-submodules=no",
            &format!("--force-with-lease={reference}:{prior}"),
            "--",
            destination,
            &format!("{commit}:{reference}"),
        ])
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_TRACE")
        .env_remove("GIT_TRACE_CURL")
        .env_remove("GIT_CURL_VERBOSE")
        .env_remove("GIT_TRACE_PACKET")
        .env_remove("GIT_TRACE2")
        .env_remove("GIT_TRACE2_EVENT")
        .env_remove("GIT_TRACE2_PERF")
        .stderr(Stdio::null());
    if let Some(header) = credential {
        command
            .env("GIT_CONFIG_COUNT", "1")
            .env("GIT_CONFIG_KEY_0", "http.extraHeader")
            .env("GIT_CONFIG_VALUE_0", format!("Authorization: {header}"));
    }
    output(command).map(|_| ())
}

struct Fake {
    bare: PathBuf,
    requests: Vec<Value>,
    #[cfg(test)]
    disable_after_push: Option<PathBuf>,
    #[cfg(test)]
    refuse_reviewers: bool,
}

impl Host for Fake {
    fn label(&self) -> &'static str {
        "fake"
    }

    fn base(&self, proposal: &Verified) -> Result<String, String> {
        let source = Repo::open(&self.bare).map_err(err)?;
        source
            .resolve(&format!("refs/heads/{}", proposal.base_branch))
            .map_err(err)
    }

    fn push(&self, dir: &Path, proposal: &Verified, commit: &str, prior: &str) -> Result<(), String> {
        push(
            dir,
            self.bare.to_str().ok_or("invalid bare path")?,
            &proposal.branch,
            commit,
            prior,
            None,
        )?;
        #[cfg(test)]
        if let Some(file) = &self.disable_after_push {
            std::fs::write(file, r#"{"tenants":["local"]}"#).map_err(err)?;
        }
        Ok(())
    }

    fn draft(
        &mut self,
        proposal: &Verified,
        commit: &str,
        authorize: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<u64, String> {
        authorize()?;
        self.requests
            .push(json!({"method":"POST","request":draft_request(proposal),"head_sha":commit}));
        Ok(1)
    }

    fn label_draft(&mut self, _: &Verified, number: u64) -> Result<(), String> {
        self.requests
            .push(json!({"number":number,"labels":["agent-authored"]}));
        Ok(())
    }

    fn reviewers(&mut self, proposal: &Verified, number: u64) -> Result<(), String> {
        #[cfg(test)]
        if self.refuse_reviewers {
            return Err("GitHub returned HTTP 422".into());
        }
        self.requests
            .push(json!({"number":number,"reviewers":reviewer_request(proposal)}));
        Ok(())
    }
}

trait GitHubHttp {
    fn call(
        &self,
        url: &str,
        headers: &[(&str, String)],
        payload: Option<(bool, &Value)>,
    ) -> Result<Value, String>;
}

impl GitHubHttp for Client {
    fn call(
        &self,
        url: &str,
        headers: &[(&str, String)],
        payload: Option<(bool, &Value)>,
    ) -> Result<Value, String> {
        let response = match payload {
            Some((update, data)) => self.write_once(update, url, headers, data),
            None => self.get(url, headers),
        };
        let response = response.map_err(|e| match e {
            HttpError::Status { status, .. } => format!("GitHub returned HTTP {status}"),
            _ => "GitHub request failed".into(),
        })?;
        response.json().map_err(|_| "invalid GitHub response".into())
    }
}

struct GitHub<C = Client> {
    broker: ProposerBroker,
    client: C,
}

fn draft_request(proposal: &Verified) -> Value {
    json!({"title":proposal.title,"body":proposal.body,"head":proposal.branch,"base":proposal.base_branch,"draft":true})
}

fn reviewer_request(proposal: &Verified) -> Value {
    json!({"reviewers":proposal.users,"team_reviewers":proposal.teams})
}

impl<C: GitHubHttp> GitHub<C> {
    fn credential(&self, proposal: &Verified, permission: &str) -> Result<Credential, String> {
        let grant = self
            .broker
            .grant(&proposal.repository, policy_gate::now()?)
            .map_err(err)?;
        self.broker
            .credential(&grant, &proposal.repository, permission, policy_gate::now()?)
            .map_err(err)
    }

    fn request(
        &self,
        proposal: &Verified,
        path: &str,
        payload: Option<(bool, &Value)>,
    ) -> Result<Value, String> {
        let header = self.credential(proposal, "pull_requests:write")?.header();
        let url = format!("https://api.github.com/repos/{}{path}", proposal.repository);
        let headers = [
            ("authorization", header),
            ("accept", "application/vnd.github+json".into()),
        ];
        self.client.call(&url, &headers, payload)
    }
}

impl<C: GitHubHttp> Host for GitHub<C> {
    fn label(&self) -> &'static str {
        "github"
    }

    fn base(&self, proposal: &Verified) -> Result<String, String> {
        let response = self.request(
            proposal,
            &format!("/git/ref/heads/{}", proposal.base_branch),
            None,
        )?;
        response["object"]["sha"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "missing GitHub base SHA".into())
    }

    fn push(&self, dir: &Path, proposal: &Verified, commit: &str, prior: &str) -> Result<(), String> {
        let Credential::Bearer(token) = self.credential(proposal, "contents:write")? else {
            return Err("GitHub write credential must be a token".into());
        };
        let header = Credential::Basic("x-access-token".into(), token).header();
        let url = format!("https://github.com/{}.git", proposal.repository);
        push(dir, &url, &proposal.branch, commit, prior, Some(&header))
    }

    fn draft(
        &mut self,
        proposal: &Verified,
        commit: &str,
        authorize: &mut dyn FnMut() -> Result<(), String>,
    ) -> Result<u64, String> {
        let owner = proposal
            .repository
            .split_once('/')
            .ok_or("missing repository owner")?
            .0;
        let path = format!(
            "/pulls?state=open&head={owner}:{}&base={}",
            proposal.branch, proposal.base_branch
        );
        let existing = self.request(proposal, &path, None)?;
        let results = existing
            .as_array()
            .ok_or("invalid pull-request search response")?;
        authorize()?;
        let response = match results.as_slice() {
            [] => self.request(proposal, "/pulls", Some((false, &draft_request(proposal))))?,
            [draft]
                if draft["draft"] == true
                    && draft["head"]["sha"] == commit
                    && draft["head"]["repo"]["full_name"]
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case(&proposal.repository)) =>
            {
                let number = draft["number"].as_u64().ok_or("missing draft number")?;
                self.request(
                    proposal,
                    &format!("/pulls/{number}"),
                    Some((true, &json!({"title":proposal.title,"body":proposal.body}))),
                )?
            }
            _ => {
                return Err(
                    "branch is already associated with an unrelated or non-draft pull request".into(),
                );
            }
        };
        if response["draft"] != true || response["head"]["sha"] != commit {
            return Err("GitHub did not confirm the current draft".into());
        }
        response["number"]
            .as_u64()
            .ok_or_else(|| "missing draft number".into())
    }

    fn label_draft(&mut self, proposal: &Verified, number: u64) -> Result<(), String> {
        self.request(
            proposal,
            &format!("/issues/{number}/labels"),
            Some((false, &json!({"labels":["agent-authored"]}))),
        )
        .map(|_| ())
    }

    fn reviewers(&mut self, proposal: &Verified, number: u64) -> Result<(), String> {
        self.request(
            proposal,
            &format!("/pulls/{number}/requested_reviewers"),
            Some((false, &reviewer_request(proposal))),
        )
        .map(|_| ())
    }
}

fn host_admission(log: &mut Journal, home: &Path, proposal: &Verified, action: &str) -> Result<(), String> {
    let manifest = log.manifest();
    let disabled = policy_gate::write_disabled(home, &manifest.scope, &proposal.repository)?
        || policy_gate::write_disabled(home, &manifest.scope, &manifest.repository.to_string_lossy())?;
    let mut resource = Resource::local(
        &proposal.repository,
        disabled || Journal::cancel_requested(log.dir()),
    );
    resource.branch = &proposal.branch;
    resource.attestation_valid = policy_gate::now()?
        .checked_sub(proposal.signed_at)
        .is_some_and(|age| age <= MAX_AGE_SECONDS);
    policy_gate::admit(log, Caller::Proposer, Action::Proposer(action), resource)
}

fn publish(
    log: &mut Journal,
    home: &Path,
    proposal: &Verified,
    host: &mut dyn Host,
) -> Result<Value, String> {
    host_admission(log, home, proposal, "push")?;
    let branch = &proposal.branch;
    let dir = tempfile::tempdir_in(log.dir()).map_err(err)?;
    let commit = materialize(
        dir.path(),
        &log.manifest().repository,
        proposal,
        &log.manifest().id,
    )?;
    let previous = document(log, "pushed_proposal")
        .ok()
        .filter(|data| data["repo"] == proposal.repository && data["host"] == host.label());
    let prior = previous
        .as_ref()
        .and_then(|data| data["commit"].as_str())
        .unwrap_or("");
    if host.base(proposal)? != proposal.base {
        return Err("host base moved; verify the new base".into());
    }
    host_admission(log, home, proposal, "push")?;
    host.push(dir.path(), proposal, &commit, prior)?;
    let record = json!({"repo":proposal.repository,"host":host.label(),"branch":branch,"commit":commit});
    log.commit(vec![artifact(log, "pushed_proposal", &record)?])
        .map_err(err)?;
    if host.base(proposal)? != proposal.base {
        return Err("host base moved after push; draft refused".into());
    }
    host_admission(log, home, proposal, "open_draft_pr")?;
    let number = host.draft(proposal, &commit, &mut || {
        host_admission(log, home, proposal, "open_draft_pr")
    })?;
    host_admission(log, home, proposal, "draft_metadata")?;
    host.label_draft(proposal, number)?;
    host_admission(log, home, proposal, "draft_metadata")?;
    // The draft already exists. A host refusal, such as GitHub's refusal to request review from the
    // pull-request author, is recorded with the published draft. Branch protection still requires the
    // code owner's review.
    let reviewers = match host.reviewers(proposal, number) {
        Ok(()) => json!({"requested":true}),
        Err(error) => json!({"requested":false,"error":cerag_sandbox::output::redact(&error)}),
    };
    let mut result = record;
    result["draft"] = json!(number);
    result["reviewers"] = reviewers;
    log.commit(vec![artifact(log, "published_proposal", &result)?])
        .map_err(err)?;
    Ok(result)
}

pub(crate) fn command(args: &[&str]) -> ExitCode {
    let result = (|| {
        let ["drill", run, "--repo", repo, "--host", host, rest @ ..] = args else {
            return Err(USAGE.into());
        };
        let home = cerag_daemon::paths::home();
        let input = Labeled::system((*repo).to_owned());
        let repository = flow::repository(&input)?.to_ascii_lowercase();
        let repository = repository.as_str();
        let mut log = crate::run_cmd::open(run)?;
        let proposal = verified(&log, &home, repository, policy_gate::now()?)?;
        // The drill is an operator command. A managed model cannot choose a destination or invoke it.
        let operator = policy_gate::operator(&home);
        let disabled = policy_gate::write_disabled(&home, &log.manifest().scope, repository)?;
        policy_gate::admit(
            &mut log,
            Caller::Operator(operator.as_ref().ok()),
            Action::Operator("proposal_drill"),
            Resource::local(repository, disabled),
        )?;
        operator?;
        match (*host, rest) {
            ("github", []) => {
                let broker = ProposerBroker::from_file(&home.join("policy/proposer.secrets"))?;
                let client = Client::for_writes().map_err(|_| "GitHub client initialization failed")?;
                publish(&mut log, &home, &proposal, &mut GitHub { broker, client })
            }
            ("fake", ["--bare", path]) => {
                let bare = std::fs::canonicalize(path).map_err(err)?;
                let mut fake = Fake {
                    bare,
                    requests: Vec::new(),
                    #[cfg(test)]
                    disable_after_push: None,
                    #[cfg(test)]
                    refuse_reviewers: false,
                };
                if git(&fake.bare, &["rev-parse", "--is-bare-repository"])?.trim() != "true" {
                    return Err("fake host requires an existing local bare repository".into());
                }
                let mut result = publish(&mut log, &home, &proposal, &mut fake)?;
                result["requests"] = json!(fake.requests);
                Ok(result)
            }
            _ => Err(USAGE.into()),
        }
    })();
    match result {
        Ok(result) => {
            println!("{result:#}");
            ExitCode::SUCCESS
        }
        Err(error) => crate::index_cmd::fail(error),
    }
}

#[cfg(test)]
pub(crate) fn exercise_fake(log: &mut Journal, home: &Path, repository: &str) {
    let now = policy_gate::now().unwrap();
    let proposal = verified(log, home, repository, now).unwrap();
    assert!(verified(log, home, "other/repo", now).is_err());
    assert!(verified(log, home, repository, now + MAX_AGE_SECONDS + 1).is_err());
    let foreign = tempfile::tempdir().unwrap();
    attest::Signer::load_or_create(&foreign.path().join("keys")).unwrap();
    assert!(verified(log, foreign.path(), repository, now).is_err());
    let original = document(log, "seal").unwrap();
    let mut forged = original.clone();
    let signer = attest::Signer::load_or_create(&foreign.path().join("keys")).unwrap();
    let key = std::fs::read_to_string(&signer.public_pem).unwrap();
    let envelope = serde_json::from_value(original["attestation"].clone()).unwrap();
    let trusted = std::fs::read_to_string(home.join("keys/attestation.pub.pem")).unwrap();
    let st = attest::verify(
        &envelope,
        &attest::raw_from_pem(&trusted).unwrap(),
        proposal.patch.as_bytes(),
    )
    .unwrap();
    forged["public_key_pem"] = json!(key);
    forged["attestation"] = json!(signer.sign(&st));
    log.commit(vec![artifact(log, "seal", &forged).unwrap()]).unwrap();
    assert!(
        verified(log, home, repository, now)
            .err()
            .unwrap()
            .contains("no valid signature")
    );
    log.commit(vec![artifact(log, "seal", &original).unwrap()])
        .unwrap();
    let bare = tempfile::tempdir().unwrap();
    git(bare.path(), &["init", "--bare", "--quiet", "--template="]).unwrap();
    let base = format!("{}:refs/heads/{}", proposal.base, proposal.base_branch);
    git(
        bare.path(),
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--end-of-options",
            log.manifest().repository.to_str().unwrap(),
            &base,
        ],
    )
    .unwrap();
    let manifest = log.manifest().clone();
    let switch = home.join("policy/write-disabled.json");
    std::fs::create_dir_all(switch.parent().unwrap()).unwrap();
    std::fs::write(
        &switch,
        json!({"repositories":{manifest.scope.clone():[repository]}}).to_string(),
    )
    .unwrap();
    let mut host = Fake {
        bare: bare.path().into(),
        requests: vec![],
        disable_after_push: None,
        refuse_reviewers: false,
    };
    let start = std::time::Instant::now();
    assert!(
        publish(log, home, &proposal, &mut host)
            .unwrap_err()
            .contains("write-disabled")
    );
    let elapsed = start.elapsed();
    eprintln!("proposer write admission denied after {} ms", elapsed.as_millis());
    assert!(host.requests.is_empty() && elapsed.as_secs() < 60);
    let branch = format!("refs/heads/{}", proposal.branch);
    assert!(Repo::open(bare.path()).unwrap().resolve(&branch).is_err());
    std::fs::remove_file(&switch).unwrap();

    host.disable_after_push = Some(switch.clone());
    let start = std::time::Instant::now();
    assert!(
        publish(log, home, &proposal, &mut host)
            .unwrap_err()
            .contains("write-disabled")
    );
    let elapsed = start.elapsed();
    eprintln!("proposer write admission denied after {} ms", elapsed.as_millis());
    assert!(host.requests.is_empty() && elapsed.as_secs() < 60);
    assert!(Repo::open(bare.path()).unwrap().resolve(&branch).is_ok());
    host.disable_after_push = None;
    std::fs::remove_file(&switch).unwrap();

    let result = publish(log, home, &proposal, &mut host).unwrap();
    assert_eq!(result["draft"], 1);
    let actual = Repo::open(bare.path()).unwrap().resolve(&branch).unwrap();
    assert_eq!(result["commit"], actual);
    assert_eq!(
        git(bare.path(), &["rev-parse", &format!("{actual}^")])
            .unwrap()
            .trim(),
        proposal.base
    );
    let request = &host.requests[0]["request"];
    assert_eq!(request["draft"], true);
    assert_eq!(request["base"], proposal.base_branch);
    assert_eq!(request["head"], proposal.branch);
    let body = request["body"].as_str().unwrap();
    for heading in [
        "Plan",
        "Verification",
        "Uncertainty",
        "Citations",
        "Similar code left unchanged",
        "Trace reference",
    ] {
        assert!(body.contains(heading));
    }
    assert!(!body.contains("https://evil.example"));
    assert_eq!(host.requests[1]["labels"], json!(["agent-authored"]));
    assert_eq!(
        host.requests[2]["reviewers"]["reviewers"],
        json!(["fixture-owner"])
    );
    assert_eq!(
        host.requests[2]["reviewers"]["team_reviewers"],
        json!(["changes"])
    );
    assert_eq!(result["reviewers"], json!({"requested":true}));
    assert_eq!(
        publish(log, home, &proposal, &mut host).unwrap()["commit"],
        actual
    );

    host.refuse_reviewers = true;
    let refused = publish(log, home, &proposal, &mut host).unwrap();
    assert_eq!(refused["draft"], 1);
    assert_eq!(refused["commit"], actual);
    assert_eq!(
        refused["reviewers"],
        json!({"requested":false,"error":"GitHub returned HTTP 422"})
    );
    assert_eq!(document(log, "published_proposal").unwrap(), refused);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_adapter_uses_the_scoped_broker_and_draft_endpoints_offline() {
        use std::{cell::RefCell, collections::VecDeque, io::Write, os::unix::fs::OpenOptionsExt};

        struct Script {
            replies: RefCell<VecDeque<Value>>,
            requests: RefCell<Vec<(String, &'static str, Value)>>,
        }

        impl GitHubHttp for Script {
            fn call(
                &self,
                url: &str,
                headers: &[(&str, String)],
                request: Option<(bool, &Value)>,
            ) -> Result<Value, String> {
                assert!(
                    headers
                        .iter()
                        .any(|(key, value)| *key == "authorization" && value.starts_with("Bearer "))
                );
                let (method, body) = match request {
                    Some((true, body)) => ("PATCH", body.clone()),
                    Some((false, body)) => ("POST", body.clone()),
                    None => ("GET", Value::Null),
                };
                self.requests.borrow_mut().push((url.into(), method, body));
                self.replies
                    .borrow_mut()
                    .pop_front()
                    .ok_or_else(|| "unexpected request".into())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap()
            .write_all(b"github-write:acme/sample=bearer:offline_fixture\n")
            .unwrap();
        let proposal = Verified {
            repository: "acme/sample".into(),
            base_branch: "main".into(),
            branch: "cerag/run".into(),
            base: "base".into(),
            patch: String::new(),
            signed_at: 0,
            title: "Fixture".into(),
            body: "Plan".into(),
            users: vec!["owner".into()],
            teams: vec!["team".into()],
        };
        let draft =
            json!({"number":7,"head":{"sha":"commit","repo":{"full_name":"acme/sample"}},"draft":true});
        let client = Script {
            replies: RefCell::new(
                [
                    json!({"object":{"sha":"base"}}),
                    json!([]),
                    draft.clone(),
                    json!([]),
                    json!({}),
                    json!([draft.clone()]),
                    draft,
                ]
                .into(),
            ),
            requests: RefCell::new(vec![]),
        };
        let mut host = GitHub {
            broker: ProposerBroker::from_file(&path).unwrap(),
            client,
        };
        assert_eq!(host.base(&proposal).unwrap(), "base");
        let mut authorized = || Ok(());
        assert_eq!(host.draft(&proposal, "commit", &mut authorized).unwrap(), 7);
        host.label_draft(&proposal, 7).unwrap();
        host.reviewers(&proposal, 7).unwrap();
        assert_eq!(host.draft(&proposal, "commit", &mut authorized).unwrap(), 7);
        let requests = host.client.requests.borrow();
        assert_eq!(requests[2].0, "https://api.github.com/repos/acme/sample/pulls");
        assert_eq!(requests[2].1, "POST");
        assert_eq!(requests[2].2["draft"], true);
        assert_eq!(requests[3].2["labels"], json!(["agent-authored"]));
        assert_eq!(requests[4].2["team_reviewers"], json!(["team"]));
        assert_eq!(requests[6].1, "PATCH");
        assert_eq!(requests[6].0, "https://api.github.com/repos/acme/sample/pulls/7");
    }

    #[test]
    fn publisher_enforces_limits_from_git_numstat() {
        assert!(enforce_size("200\t200\ta\0").is_ok());
        assert!(enforce_size("201\t200\ta\0").is_err());
        let stats = |files| (0..files).map(|i| format!("1\t0\tfile{i}\0")).collect::<String>();
        assert!(enforce_size(&stats(20)).is_ok());
        assert!(enforce_size(&stats(21)).is_err());
        assert!(enforce_size("-\t-\timage.png\0").is_err());
        assert!(enforce_size("").is_err());
    }
}
