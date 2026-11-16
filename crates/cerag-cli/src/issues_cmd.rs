//! `cerag issues sync`: pull requests and issues from GitHub or GitLab into the local index (BP-23),
//! for the `issues` tool in local mode. Servers get them from the event pipeline instead.
//!
//! ```text
//! cerag issues sync --from github.com/acme/shop [--repo DIR] [--name REPO] [--days N]
//! cerag issues sync --from gitlab.example.com/acme/shop --api https://gitlab.example.com/api/v4
//! ```
//!
//! The token comes from `GITHUB_TOKEN` or `GITLAB_TOKEN` (or the variable `--token-env` names); it is
//! never written anywhere. Without one, only public repositories can be read.

use crate::index_cmd::{fail, open};
use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
use cerag_connectors::gitlab::{GitLab, GitLabConfig};
use cerag_connectors::{Connector, RepoName};
use std::process::ExitCode;

const USAGE: &str = "usage: cerag issues sync --from HOST/OWNER/NAME [--repo DIR] [--name REPO] [--days N] \
[--api URL] [--token-env VAR]";

/// `cerag issues sync …`.
pub fn sync(args: &[&str]) -> ExitCode {
    let mut from = None;
    let mut repo_dir = ".".to_string();
    let mut name = None;
    let mut days: Option<u64> = Some(90);
    let mut api = None;
    let mut token_env = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let v = it.next().copied();
        match (*a, v) {
            ("--from", Some(v)) => from = Some(v.to_string()),
            ("--repo", Some(v)) => repo_dir = v.to_string(),
            ("--name", Some(v)) => name = Some(v.to_string()),
            ("--days", Some("all")) => days = None,
            ("--days", Some(v)) => match v.parse() {
                Ok(d) => days = Some(d),
                Err(_) => return fail("--days needs a number or `all`"),
            },
            ("--api", Some(v)) => api = Some(v.to_string()),
            ("--token-env", Some(v)) => token_env = Some(v.to_string()),
            _ => return fail(USAGE),
        }
    }
    let Some(from) = from else { return fail(USAGE) };
    let Some(remote) = RepoName::parse(&from) else {
        return fail(format!("`{from}` is not HOST/OWNER/NAME"));
    };
    let gitlab = remote.host != "github.com"
        && (remote.host.contains("gitlab") || api.as_deref().is_some_and(|a| a.contains("/api/v4")));
    let var = token_env.unwrap_or_else(|| if gitlab { "GITLAB_TOKEN" } else { "GITHUB_TOKEN" }.into());
    let token = std::env::var(&var).ok().filter(|t| !t.is_empty());
    let connector: Box<dyn Connector> = if gitlab {
        let base = format!("https://{}", remote.host);
        match GitLab::new(GitLabConfig {
            host: remote.host.clone(),
            api: api.unwrap_or_else(|| format!("{base}/api/v4")),
            token,
            webhook_secret: None,
            ca_file: None,
            git_base: base,
        }) {
            Ok(c) => Box::new(c),
            Err(e) => return fail(e),
        }
    } else {
        let mut cfg = GitHubConfig::github_com(match token {
            Some(t) => GitHubAuth::Token(t),
            None => GitHubAuth::Anonymous,
        });
        if remote.host != "github.com" {
            cfg.host = remote.host.clone();
            cfg.api = api.unwrap_or_else(|| format!("https://{}/api/v3", remote.host));
            cfg.git_base = format!("https://{}", remote.host);
        }
        match GitHub::new(cfg) {
            Ok(c) => Box::new(c),
            Err(e) => return fail(e),
        }
    };
    let catalog_name = match name {
        Some(n) => n,
        None => match std::fs::canonicalize(&repo_dir) {
            Ok(p) => format!("local:{}", p.display()),
            Err(e) => return fail(format!("{repo_dir}: {e}")),
        },
    };
    let idx = match open() {
        Ok(i) => i,
        Err(e) => return fail(e),
    };
    let since = days.map(|d| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|t| t.as_secs())
            .unwrap_or(0)
            .saturating_sub(d * 86_400)
    });
    match cerag_server::pipeline::sync_artefacts(
        connector.as_ref(),
        &remote,
        &idx.catalog,
        &catalog_name,
        since,
    ) {
        Ok((prs, issues)) => {
            println!("synced {prs} pull requests and {issues} issues from {remote} into {catalog_name}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}
