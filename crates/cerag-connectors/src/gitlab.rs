//! GitLab through a group or project access token, project webhooks and system hooks (BP-23).
//!
//! - **Authentication.** `PRIVATE-TOKEN` with `read_api` and `read_repository` scopes.
//! - **Author association** comes from membership: a member's access level decides internal or
//!   external, looked up once per user and cached.
//! - **Webhooks** carry the shared secret in `X-Gitlab-Token`, compared in constant time;
//!   `X-Gitlab-Event-UUID` is the deduplication ID. System hooks report project and membership changes.

use crate::http::Client;
use crate::model::*;
use crate::{Connector, ConnectorError, FetchAuth, Headers, iso_to_unix};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Mutex;

/// A GitLab connection.
#[derive(Clone)]
pub struct GitLabConfig {
    /// Host name: `gitlab.com`, `gitlab.example.com`.
    pub host: String,
    /// API base: `https://HOST/api/v4`.
    pub api: String,
    /// Group or project access token (`read_api`, `read_repository`).
    pub token: Option<String>,
    /// The webhook secret token.
    pub webhook_secret: Option<String>,
    /// An extra certificate authority (PEM).
    pub ca_file: Option<std::path::PathBuf>,
    /// Git base URL for clones (`https://HOST`).
    pub git_base: String,
}

impl std::fmt::Debug for GitLabConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLabConfig").field("host", &self.host).finish()
    }
}

/// The GitLab connector.
pub struct GitLab {
    cfg: GitLabConfig,
    http: Client,
    access: Mutex<BTreeMap<(String, u64), Option<u64>>>,
}

impl std::fmt::Debug for GitLab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitLab").field("host", &self.cfg.host).finish()
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

/// `owner/name` URL-encoded, GitLab's project ID form.
fn project_id(repo: &RepoName) -> String {
    crate::percent_encode(&repo.path())
}

fn repo_of(host: &str, path: &str) -> Option<RepoName> {
    let (owner, name) = path.rsplit_once('/')?;
    Some(RepoName::new(host, owner, name))
}

fn state(v: &Value) -> State {
    match s(v, "state") {
        "opened" => State::Open,
        "merged" => State::Merged,
        _ => State::Closed,
    }
}

fn labels(v: &Value) -> Vec<String> {
    v["labels"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.as_str().or_else(|| l["title"].as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Normalises one GitLab webhook payload (`event` is `X-Gitlab-Event`).
pub fn events(host: &str, event: &str, v: &Value) -> Vec<Event> {
    let project = s(&v["project"], "path_with_namespace");
    let repo = repo_of(host, project);
    let attrs = &v["object_attributes"];
    match (event, repo) {
        ("Push Hook" | "Tag Push Hook", Some(repo)) => vec![Event::Push {
            repo,
            ref_name: s(v, "ref").to_string(),
            before: s(v, "before").to_string(),
            after: s(v, "after").to_string(),
            commits: v["commits"]
                .as_array()
                .map(|c| {
                    c.iter()
                        .filter_map(|c| c["id"].as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default(),
            forced: false,
        }],
        ("Merge Request Hook", Some(repo)) => {
            let action = match s(attrs, "action") {
                "open" => "opened",
                "reopen" => "reopened",
                "close" | "merge" => "closed",
                "update" if !attrs["oldrev"].is_null() && attrs["oldrev"].is_string() => "synchronize",
                "update" => "edited",
                other => other,
            };
            vec![Event::PullRequest {
                repo,
                number: attrs["iid"].as_u64().unwrap_or(0),
                action: action.to_string(),
                head: s(&attrs["last_commit"], "id").to_string(),
                base_ref: s(attrs, "target_branch").to_string(),
                merged: s(attrs, "action") == "merge" || s(attrs, "state") == "merged",
            }]
        }
        ("Issue Hook" | "Confidential Issue Hook", Some(repo)) => vec![Event::Issue {
            repo,
            number: attrs["iid"].as_u64().unwrap_or(0),
            action: s(attrs, "action").to_string(),
        }],
        ("Note Hook" | "Confidential Note Hook", Some(repo)) => match s(attrs, "noteable_type") {
            "MergeRequest" => vec![Event::Discussion {
                repo,
                number: v["merge_request"]["iid"].as_u64().unwrap_or(0),
                on_pull_request: true,
            }],
            "Issue" => vec![Event::Discussion {
                repo,
                number: v["issue"]["iid"].as_u64().unwrap_or(0),
                on_pull_request: false,
            }],
            _ => Vec::new(),
        },
        ("System Hook", _) => {
            let name = s(v, "event_name");
            let path = v["path_with_namespace"]
                .as_str()
                .or_else(|| v["project_path_with_namespace"].as_str())
                .unwrap_or("");
            match name {
                "repository_update" | "push" => repo_of(host, s(&v["project"], "path_with_namespace"))
                    .map(|repo| {
                        let mut out = Vec::new();
                        for c in v["changes"].as_array().into_iter().flatten() {
                            out.push(Event::Push {
                                repo: repo.clone(),
                                ref_name: s(c, "ref").to_string(),
                                before: s(c, "before").to_string(),
                                after: s(c, "after").to_string(),
                                commits: Vec::new(),
                                forced: false,
                            });
                        }
                        out
                    })
                    .unwrap_or_default(),
                "project_create" | "project_destroy" | "project_rename" | "project_transfer"
                | "project_update" => repo_of(host, path)
                    .map(|repo| {
                        vec![Event::Repository {
                            repo,
                            action: name.to_string(),
                        }]
                    })
                    .unwrap_or_default(),
                // Project membership: one repository.
                "user_add_to_team" | "user_remove_from_team" | "user_update_for_team" => {
                    let project = v["project_path_with_namespace"].as_str().unwrap_or(path);
                    match repo_of(host, project) {
                        Some(repo) => vec![Event::Access {
                            owner: repo.owner.clone(),
                            repo: Some(repo),
                            action: name.to_string(),
                        }],
                        None => Vec::new(),
                    }
                }
                // Group membership: every project of the group.
                "user_add_to_group"
                | "user_remove_from_group"
                | "user_update_for_group"
                | "user_destroy"
                | "user_block" => {
                    let owner = v["group_path"]
                        .as_str()
                        .map(String::from)
                        .or_else(|| path.rsplit_once('/').map(|(o, _)| o.to_string()))
                        .unwrap_or_default();
                    vec![Event::Access {
                        owner,
                        repo: None,
                        action: name.to_string(),
                    }]
                }
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Constant-time comparison of the webhook secret.
pub fn verify_token(secret: &str, header: &str) -> bool {
    use subtle_eq::ct_eq;
    ct_eq(secret.as_bytes(), header.as_bytes())
}

mod subtle_eq {
    /// Equal-length inputs are compared without an early exit; lengths are not secret.
    pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

impl GitLab {
    /// A connector.
    pub fn new(cfg: GitLabConfig) -> Result<Self, ConnectorError> {
        let http = Client::new(cfg.ca_file.as_deref())?;
        Ok(Self {
            cfg,
            http,
            access: Mutex::new(BTreeMap::new()),
        })
    }

    fn headers(&self) -> Vec<(&'static str, String)> {
        self.cfg
            .token
            .as_ref()
            .map(|t| vec![("private-token", t.clone())])
            .unwrap_or_default()
    }

    fn url(&self, repo: &RepoName, rest: &str) -> String {
        format!("{}/projects/{}{rest}", self.cfg.api, project_id(repo))
    }

    fn all(&self, url: &str) -> Result<Vec<Value>, ConnectorError> {
        Ok(self.http.get_all(url, &self.headers())?)
    }

    /// A user's access level on the project (inherited memberships included), cached.
    fn access_level(&self, repo: &RepoName, user_id: u64) -> Result<Option<u64>, ConnectorError> {
        let key = (repo.catalog_name(), user_id);
        if let Some(l) = self.access.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Ok(*l);
        }
        let level = match self.http.get(
            &self.url(repo, &format!("/members/all/{user_id}")),
            &self.headers(),
        ) {
            Ok(r) => r.json()?["access_level"].as_u64(),
            Err(crate::http::HttpError::Status { status: 404, .. }) => None,
            Err(e) => return Err(e.into()),
        };
        self.access
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key, level);
        Ok(level)
    }

    fn author(&self, repo: &RepoName, v: &Value) -> Result<Author, ConnectorError> {
        let a = &v["author"];
        let association = match a["id"].as_u64() {
            Some(id) => Association::from_gitlab_access(self.access_level(repo, id)?),
            None => Association::None,
        };
        Ok(Author {
            login: s(a, "username").to_string(),
            association,
        })
    }

    fn notes(&self, repo: &RepoName, path: &str) -> Result<Vec<Comment>, ConnectorError> {
        let mut out = Vec::new();
        for n in self.all(&self.url(repo, &format!("{path}/notes?per_page=100&sort=asc")))? {
            if n["system"].as_bool() == Some(true) {
                continue;
            }
            let pos = &n["position"];
            out.push(Comment {
                id: n["id"].to_string(),
                author: self.author(repo, &n)?,
                body: Text::capped(s(&n, "body"), COMMENT_CAP),
                path: pos["new_path"].as_str().map(String::from),
                line: pos["new_line"].as_u64(),
                commit: pos["head_sha"].as_str().map(String::from),
                created_at: iso_to_unix(s(&n, "created_at")).unwrap_or(0),
            });
        }
        Ok(out)
    }

    fn listing(&self, repo: &RepoName, what: &str, since: Option<u64>) -> Result<Vec<u64>, ConnectorError> {
        let mut url = self.url(
            repo,
            &format!("/{what}?state=all&order_by=updated_at&sort=desc&per_page=100"),
        );
        if let Some(t) = since {
            url.push_str(&format!("&updated_after={}", crate::unix_to_iso(t)));
        }
        Ok(self.all(&url)?.iter().filter_map(|v| v["iid"].as_u64()).collect())
    }
}

impl Connector for GitLab {
    fn host(&self) -> &str {
        &self.cfg.host
    }

    fn access(&self, repo: &RepoName) -> Result<HostAccess, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers())?.json()?;
        let fork = v["forked_from_project"].is_object();
        let visibility = match v["visibility"].as_str() {
            Some("public") => ReadVisibility::Public,
            Some("internal") => ReadVisibility::AnyUser,
            _ => ReadVisibility::Listed,
        };
        if visibility != ReadVisibility::Listed {
            return Ok(HostAccess {
                visibility,
                readers: Vec::new(),
                fork,
            });
        }
        // Reporter (20) and above read code in a private project; Guest (10) does not.
        let mut readers: Vec<String> = self
            .all(&self.url(repo, "/members/all?per_page=100"))?
            .iter()
            .filter(|m| m["access_level"].as_u64().unwrap_or(0) >= 20)
            .filter(|m| m["state"].as_str().is_none_or(|st| st == "active"))
            .map(|m| s(m, "username").to_string())
            .filter(|l| !l.is_empty())
            .collect();
        readers.sort();
        readers.dedup();
        self.access.lock().unwrap_or_else(|e| e.into_inner()).clear();
        Ok(HostAccess {
            visibility,
            readers,
            fork,
        })
    }

    fn can_read(&self, repo: &RepoName, login: &str) -> Result<bool, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers())?.json()?;
        let users = self
            .http
            .get(
                &format!("{}/users?username={}", self.cfg.api, crate::percent_encode(login)),
                &self.headers(),
            )?
            .json()?;
        let Some(id) = users
            .as_array()
            .and_then(|u| u.first())
            .and_then(|u| u["id"].as_u64())
        else {
            return Ok(v["visibility"].as_str() == Some("public"));
        };
        if let Some("public" | "internal") = v["visibility"].as_str() {
            return Ok(true);
        }
        match self
            .http
            .get(&self.url(repo, &format!("/members/all/{id}")), &self.headers())
        {
            Ok(r) => Ok(r.json()?["access_level"].as_u64().unwrap_or(0) >= 20),
            Err(crate::http::HttpError::Status { status: 404, .. }) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn default_branch(&self, repo: &RepoName) -> Result<String, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers())?.json()?;
        v["default_branch"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| ConnectorError::Host(format!("{repo} has no default branch")))
    }

    fn refs(&self, repo: &RepoName) -> Result<Vec<HostRef>, ConnectorError> {
        let mut out: Vec<HostRef> = self
            .all(&self.url(repo, "/repository/branches?per_page=100"))?
            .iter()
            .map(|b| HostRef {
                name: format!("refs/heads/{}", s(b, "name")),
                commit: s(&b["commit"], "id").to_string(),
            })
            .collect();
        out.sort();
        Ok(out)
    }

    fn pull_requests(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError> {
        self.listing(repo, "merge_requests", since)
    }

    fn pull_request(&self, repo: &RepoName, number: u64) -> Result<PullRequest, ConnectorError> {
        let v = self
            .http
            .get(
                &self.url(repo, &format!("/merge_requests/{number}")),
                &self.headers(),
            )?
            .json()?;
        let body = s(&v, "description");
        let approvals = self
            .http
            .get(
                &self.url(repo, &format!("/merge_requests/{number}/approvals")),
                &self.headers(),
            )
            .ok()
            .and_then(|r| r.json().ok())
            .unwrap_or(Value::Null);
        let mut reviews = Vec::new();
        for a in approvals["approved_by"].as_array().into_iter().flatten() {
            let user = &a["user"];
            reviews.push(Review {
                id: format!("approval-{}", user["id"]),
                author: Author {
                    login: s(user, "username").to_string(),
                    association: match user["id"].as_u64() {
                        Some(id) => Association::from_gitlab_access(self.access_level(repo, id)?),
                        None => Association::None,
                    },
                },
                state: ReviewState::Approved,
                body: Text::default(),
                commit: v["sha"].as_str().map(String::from),
                submitted_at: iso_to_unix(s(&approvals, "updated_at")).unwrap_or(0),
            });
        }
        let changed_files = self
            .all(&self.url(repo, &format!("/merge_requests/{number}/diffs?per_page=100")))?
            .iter()
            .map(|d| s(d, "new_path").to_string())
            .collect();
        Ok(PullRequest {
            number,
            title: Text::capped(s(&v, "title"), COMMENT_CAP),
            body: Text::capped(body, BODY_CAP),
            state: state(&v),
            author: self.author(repo, &v)?,
            base_ref: s(&v, "target_branch").to_string(),
            base_commit: s(&v["diff_refs"], "base_sha").to_string(),
            head_ref: s(&v, "source_branch").to_string(),
            head_commit: s(&v, "sha").to_string(),
            merge_commit: v["merge_commit_sha"].as_str().map(String::from),
            labels: labels(&v),
            linked_issues: linked_issues(body),
            changed_files,
            reviews,
            comments: self.notes(repo, &format!("/merge_requests/{number}"))?,
            updated_at: iso_to_unix(s(&v, "updated_at")).unwrap_or(0),
        })
    }

    fn issues(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError> {
        self.listing(repo, "issues", since)
    }

    fn issue(&self, repo: &RepoName, number: u64) -> Result<Issue, ConnectorError> {
        let v = self
            .http
            .get(&self.url(repo, &format!("/issues/{number}")), &self.headers())?
            .json()?;
        let body = s(&v, "description");
        Ok(Issue {
            number,
            title: Text::capped(s(&v, "title"), COMMENT_CAP),
            body: Text::capped(body, BODY_CAP),
            state: state(&v),
            author: self.author(repo, &v)?,
            labels: labels(&v),
            comments: self.notes(repo, &format!("/issues/{number}"))?,
            linked: Vec::new(),
            updated_at: iso_to_unix(s(&v, "updated_at")).unwrap_or(0),
        })
    }

    fn ci_jobs(&self, repo: &RepoName, commit: &str) -> Result<Vec<cerag_core::ci::Job>, ConnectorError> {
        let url = crate::ci::repository_url(&self.cfg.api, repo, true)?;
        let headers = self.headers();
        crate::ci::gitlab(url.as_str(), commit, |url, storage| {
            Ok(self
                .http
                .ci_get(url, &headers, cerag_core::ci::INPUT_CAP, storage)?)
        })
    }

    fn fetch_auth(&self, repo: &RepoName) -> Result<FetchAuth, ConnectorError> {
        Ok(FetchAuth {
            url: format!("{}/{}.git", self.cfg.git_base, repo.path()),
            header: self.cfg.token.as_ref().map(|t| {
                format!(
                    "Authorization: Basic {}",
                    crate::base64_std(format!("oauth2:{t}").as_bytes())
                )
            }),
            refspecs: vec![
                "+refs/heads/*:refs/heads/*".into(),
                "+refs/merge-requests/*/head:refs/merge-requests/*/head".into(),
            ],
            pull_ref: "refs/merge-requests/{n}/head".into(),
        })
    }

    fn verify(&self, headers: &Headers, body: &[u8]) -> Result<Delivery, ConnectorError> {
        let secret = self
            .cfg
            .webhook_secret
            .as_deref()
            .ok_or_else(|| ConnectorError::Unauthorized("no webhook secret is configured".into()))?;
        let token = headers.get("x-gitlab-token").map(String::as_str).unwrap_or("");
        if !verify_token(secret, token) {
            return Err(ConnectorError::Unauthorized("bad webhook token".into()));
        }
        let id = headers
            .get("x-gitlab-event-uuid")
            .or_else(|| headers.get("x-gitlab-webhook-uuid"))
            .or_else(|| headers.get("idempotency-key"))
            .cloned()
            .ok_or_else(|| ConnectorError::BadRequest("no X-Gitlab-Event-UUID".into()))?;
        let event = headers
            .get("x-gitlab-event")
            .cloned()
            .ok_or_else(|| ConnectorError::BadRequest("no X-Gitlab-Event".into()))?;
        let v: Value =
            serde_json::from_slice(body).map_err(|e| ConnectorError::BadRequest(format!("bad JSON: {e}")))?;
        Ok(Delivery {
            events: events(&self.cfg.host, &event, &v),
            id,
            host: self.cfg.host.clone(),
            event,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn merge_request_actions_map_to_pull_request_events() {
        let mr = |action: &str, oldrev: Value| {
            json!({
                "object_kind": "merge_request",
                "project": {"path_with_namespace": "acme/platform/api"},
                "object_attributes": {"iid": 5, "action": action, "oldrev": oldrev,
                    "last_commit": {"id": "h"}, "target_branch": "main", "state": "opened"}
            })
        };
        let action = |v: &Value| match &events("gitlab.example.com", "Merge Request Hook", v)[0] {
            Event::PullRequest { action, repo, .. } => {
                assert_eq!(repo.owner, "acme/platform");
                action.clone()
            }
            e => panic!("{e:?}"),
        };
        assert_eq!(action(&mr("open", Value::Null)), "opened");
        assert_eq!(action(&mr("update", json!("old"))), "synchronize");
        assert_eq!(action(&mr("update", Value::Null)), "edited");
        assert_eq!(action(&mr("merge", Value::Null)), "closed");
    }

    #[test]
    fn notes_and_system_hooks_normalise() {
        let note = json!({
            "project": {"path_with_namespace": "acme/api"},
            "object_attributes": {"noteable_type": "Issue"}, "issue": {"iid": 8}
        });
        assert!(matches!(
            &events("gl", "Note Hook", &note)[..],
            [Event::Discussion {
                number: 8,
                on_pull_request: false,
                ..
            }]
        ));
        let sys = json!({"event_name": "repository_update", "project": {"path_with_namespace": "acme/api"},
            "changes": [{"ref": "refs/heads/main", "before": "a", "after": "b"}]});
        assert!(
            matches!(&events("gl", "System Hook", &sys)[..], [Event::Push { after, .. }] if after == "b")
        );
        let member = json!({"event_name": "user_add_to_group", "group_path": "acme"});
        assert!(
            matches!(&events("gl", "System Hook", &member)[..], [Event::Access { owner, .. }] if owner == "acme")
        );
    }

    #[test]
    fn tokens_compare_exactly() {
        assert!(verify_token("s3cret", "s3cret"));
        assert!(!verify_token("s3cret", "s3creT"));
        assert!(!verify_token("s3cret", ""));
    }
}
