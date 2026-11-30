//! GitHub through a read-only GitHub App (BP-23): contents, metadata, pull requests, issues and checks
//! (read). A personal access token works too, for local mode and tests.
//!
//! - **App authentication.** An RS256 JSON Web Token signed with the App's private key (ten minutes,
//!   backdated a minute for clock skew) is exchanged for an installation token, cached until five
//!   minutes before it expires.
//! - **Webhooks** are verified with HMAC-SHA256 over the raw body (`X-Hub-Signature-256`) in constant
//!   time; `X-GitHub-Delivery` is the deduplication ID.
//! - **Fetching** uses the installation token as a Basic credential, passed to Git through environment
//!   variables, never on a command line.

use crate::http::{Client, HttpError};
use crate::model::*;
use crate::{Connector, ConnectorError, FetchAuth, Headers, base64_url, iso_to_unix};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::Sha256;
use std::sync::Mutex;

/// How CERAG authenticates to GitHub.
#[derive(Clone)]
pub enum GitHubAuth {
    /// A GitHub App installation.
    App {
        /// App ID.
        app_id: u64,
        /// Installation ID for the organisation.
        installation_id: u64,
        /// The App's private key (PEM, PKCS #1 or PKCS #8).
        private_key_pem: String,
    },
    /// A token (personal access token, or a fixed installation token).
    Token(String),
    /// No credentials: public repositories only.
    Anonymous,
}

impl std::fmt::Debug for GitHubAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitHubAuth::App {
                app_id,
                installation_id,
                ..
            } => write!(f, "App(app {app_id}, installation {installation_id})"),
            GitHubAuth::Token(_) => f.write_str("Token(…)"),
            GitHubAuth::Anonymous => f.write_str("Anonymous"),
        }
    }
}

/// A GitHub connection.
#[derive(Debug, Clone)]
pub struct GitHubConfig {
    /// Web host for clone URLs: `github.com`, or a GitHub Enterprise Server host.
    pub host: String,
    /// API base: `https://api.github.com`, or `https://HOST/api/v3`.
    pub api: String,
    /// Credentials.
    pub auth: GitHubAuth,
    /// The webhook secret; deliveries are refused without one.
    pub webhook_secret: Option<String>,
    /// An extra certificate authority (PEM), for Enterprise Server behind a private CA.
    pub ca_file: Option<std::path::PathBuf>,
    /// Git URL scheme and authority for clones (`https://github.com`); tests point it elsewhere.
    pub git_base: String,
}

impl GitHubConfig {
    /// github.com with the given credentials.
    pub fn github_com(auth: GitHubAuth) -> Self {
        Self {
            host: "github.com".into(),
            api: "https://api.github.com".into(),
            auth,
            webhook_secret: None,
            ca_file: None,
            git_base: "https://github.com".into(),
        }
    }
}

/// The GitHub connector.
pub struct GitHub {
    cfg: GitHubConfig,
    http: Client,
    token: Mutex<Option<(String, u64)>>,
    now: fn() -> u64,
}

impl std::fmt::Debug for GitHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHub")
            .field("host", &self.cfg.host)
            .field("auth", &self.cfg.auth)
            .finish()
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Signs an App JSON Web Token: `iat` a minute in the past, `exp` nine minutes ahead.
pub fn app_jwt(app_id: u64, private_key_pem: &str, now: u64) -> Result<String, ConnectorError> {
    use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
    use rustls::pki_types::PrivateKeyDer;
    use rustls::pki_types::pem::PemObject;
    let key = PrivateKeyDer::from_pem_slice(private_key_pem.as_bytes())
        .map_err(|e| ConnectorError::Config(format!("App private key: {e}")))?;
    let pair = match &key {
        PrivateKeyDer::Pkcs1(k) => RsaKeyPair::from_der(k.secret_pkcs1_der()),
        PrivateKeyDer::Pkcs8(k) => RsaKeyPair::from_pkcs8(k.secret_pkcs8_der()),
        _ => return Err(ConnectorError::Config("App private key must be RSA".into())),
    }
    .map_err(|e| ConnectorError::Config(format!("App private key: {e}")))?;
    let header = base64_url(br#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = base64_url(
        json!({"iat": now.saturating_sub(60), "exp": now + 540, "iss": app_id.to_string()})
            .to_string()
            .as_bytes(),
    );
    let signing_input = format!("{header}.{claims}");
    let mut sig = vec![0u8; pair.public().modulus_len()];
    pair.sign(
        &RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signing_input.as_bytes(),
        &mut sig,
    )
    .map_err(|_| ConnectorError::Config("signing the App token failed".into()))?;
    Ok(format!("{signing_input}.{}", base64_url(&sig)))
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn author(v: &Value) -> Author {
    Author {
        login: v["user"]["login"].as_str().unwrap_or("ghost").to_string(),
        association: Association::from_github(s(v, "author_association")),
    }
}

fn labels(v: &Value) -> Vec<String> {
    v["labels"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| l["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn comment(v: &Value) -> Comment {
    Comment {
        id: v["id"].to_string(),
        author: author(v),
        body: Text::capped(s(v, "body"), COMMENT_CAP),
        path: v["path"].as_str().map(String::from),
        line: v["line"].as_u64().or_else(|| v["original_line"].as_u64()),
        commit: v["commit_id"].as_str().map(String::from),
        created_at: iso_to_unix(s(v, "created_at")).unwrap_or(0),
    }
}

fn review(v: &Value) -> Review {
    Review {
        id: v["id"].to_string(),
        author: author(v),
        state: match s(v, "state") {
            "APPROVED" => ReviewState::Approved,
            "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
            "DISMISSED" => ReviewState::Dismissed,
            "PENDING" => ReviewState::Pending,
            _ => ReviewState::Commented,
        },
        body: Text::capped(s(v, "body"), COMMENT_CAP),
        commit: v["commit_id"].as_str().map(String::from),
        submitted_at: iso_to_unix(s(v, "submitted_at")).unwrap_or(0),
    }
}

/// A pull request from the REST list or detail object, without files, reviews and comments.
pub fn pull_request_from(v: &Value) -> PullRequest {
    let body = s(v, "body");
    PullRequest {
        number: v["number"].as_u64().unwrap_or(0),
        title: Text::capped(s(v, "title"), COMMENT_CAP),
        body: Text::capped(body, BODY_CAP),
        state: if !v["merged_at"].is_null() && v["merged_at"].is_string() {
            State::Merged
        } else if s(v, "state") == "open" {
            State::Open
        } else {
            State::Closed
        },
        author: author(v),
        base_ref: s(&v["base"], "ref").to_string(),
        base_commit: s(&v["base"], "sha").to_string(),
        head_ref: s(&v["head"], "ref").to_string(),
        head_commit: s(&v["head"], "sha").to_string(),
        merge_commit: v["merge_commit_sha"]
            .as_str()
            .filter(|_| v["merged_at"].is_string())
            .map(String::from),
        labels: labels(v),
        linked_issues: linked_issues(body),
        changed_files: Vec::new(),
        reviews: Vec::new(),
        comments: Vec::new(),
        updated_at: iso_to_unix(s(v, "updated_at")).unwrap_or(0),
    }
}

/// An issue from the REST object, without comments.
pub fn issue_from(v: &Value) -> Issue {
    let body = s(v, "body");
    Issue {
        number: v["number"].as_u64().unwrap_or(0),
        title: Text::capped(s(v, "title"), COMMENT_CAP),
        body: Text::capped(body, BODY_CAP),
        state: if s(v, "state") == "open" {
            State::Open
        } else {
            State::Closed
        },
        author: author(v),
        labels: labels(v),
        comments: Vec::new(),
        linked: mentions(body),
        updated_at: iso_to_unix(s(v, "updated_at")).unwrap_or(0),
    }
}

/// `#N` references and 40-hex commit IDs a text mentions, as `#N` and SHAs.
fn mentions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in text.split(|c: char| c.is_whitespace() || ",.;:()[]".contains(c)) {
        let keep = (w.starts_with('#') && w.len() > 1 && w[1..].bytes().all(|b| b.is_ascii_digit()))
            || (w.len() == 40 && w.bytes().all(|b| b.is_ascii_hexdigit()));
        if keep && !out.iter().any(|o| o == w) {
            out.push(w.to_string());
        }
    }
    out
}

fn repo_of(host: &str, v: &Value) -> Option<RepoName> {
    let full = v["repository"]["full_name"].as_str()?;
    let (owner, name) = full.rsplit_once('/')?;
    Some(RepoName::new(host, owner, name))
}

/// Normalises one GitHub webhook payload (`event` is `X-GitHub-Event`).
pub fn events(host: &str, event: &str, v: &Value) -> Vec<Event> {
    let repo = repo_of(host, v);
    let action = s(v, "action").to_string();
    match (event, repo) {
        ("push", Some(repo)) => vec![Event::Push {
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
            forced: v["forced"].as_bool().unwrap_or(false),
        }],
        ("pull_request", Some(repo)) => vec![Event::PullRequest {
            repo,
            number: v["number"]
                .as_u64()
                .or_else(|| v["pull_request"]["number"].as_u64())
                .unwrap_or(0),
            action,
            head: s(&v["pull_request"]["head"], "sha").to_string(),
            base_ref: s(&v["pull_request"]["base"], "ref").to_string(),
            merged: v["pull_request"]["merged"].as_bool().unwrap_or(false),
        }],
        ("issues", Some(repo)) => vec![Event::Issue {
            repo,
            number: v["issue"]["number"].as_u64().unwrap_or(0),
            action,
        }],
        ("issue_comment", Some(repo)) => vec![Event::Discussion {
            repo,
            number: v["issue"]["number"].as_u64().unwrap_or(0),
            on_pull_request: v["issue"]["pull_request"].is_object(),
        }],
        (
            "pull_request_review" | "pull_request_review_comment" | "pull_request_review_thread",
            Some(repo),
        ) => vec![Event::Discussion {
            repo,
            number: v["pull_request"]["number"].as_u64().unwrap_or(0),
            on_pull_request: true,
        }],
        ("repository", Some(repo)) => vec![Event::Repository { repo, action }],
        ("member", Some(repo)) => vec![Event::Access {
            owner: repo.owner.clone(),
            repo: Some(repo),
            action,
        }],
        // A team gained or lost a repository.
        ("team", Some(repo)) => vec![Event::Access {
            owner: repo.owner.clone(),
            repo: Some(repo),
            action,
        }],
        ("installation" | "installation_repositories", _) => {
            let owner = s(&v["installation"]["account"], "login").to_string();
            let mut out = Vec::new();
            for (key, act) in [
                ("repositories", action.as_str()),
                ("repositories_added", "added"),
                ("repositories_removed", "removed"),
            ] {
                for r in v[key].as_array().into_iter().flatten() {
                    if let Some((o, n)) = s(r, "full_name").rsplit_once('/') {
                        out.push(Event::Repository {
                            repo: RepoName::new(host, o, n),
                            action: act.to_string(),
                        });
                    }
                }
            }
            out.push(Event::Access {
                owner,
                repo: None,
                action,
            });
            out
        }
        ("team" | "membership" | "organization" | "team_add", _) => vec![Event::Access {
            owner: s(&v["organization"], "login").to_string(),
            repo: None,
            action,
        }],
        _ => Vec::new(),
    }
}

/// Verifies `X-Hub-Signature-256` over the raw body, in constant time.
pub fn verify_signature(secret: &str, body: &[u8], header: &str) -> bool {
    let Some(hex) = header.strip_prefix("sha256=") else {
        return false;
    };
    let Some(expected) = crate::unhex(hex) else {
        return false;
    };
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret.as_bytes()) else {
        return false;
    };
    mac.update(body);
    mac.verify_slice(&expected).is_ok()
}

impl GitHub {
    /// A connector.
    pub fn new(cfg: GitHubConfig) -> Result<Self, ConnectorError> {
        let http = Client::new(cfg.ca_file.as_deref())?;
        Ok(Self {
            cfg,
            http,
            token: Mutex::new(None),
            now: unix_now,
        })
    }

    /// The HTTP client (for its counters and rate-limit settings).
    pub fn http(&mut self) -> &mut Client {
        &mut self.http
    }

    /// The HTTP client's counters.
    pub fn stats(&self) -> crate::http::HttpStats {
        self.http.stats()
    }

    /// A token for API calls and fetches.
    fn token(&self) -> Result<Option<String>, ConnectorError> {
        match &self.cfg.auth {
            GitHubAuth::Anonymous => Ok(None),
            GitHubAuth::Token(t) => Ok(Some(t.clone())),
            GitHubAuth::App {
                app_id,
                installation_id,
                private_key_pem,
            } => {
                let now = (self.now)();
                let mut cached = self.token.lock().unwrap_or_else(|e| e.into_inner());
                if let Some((t, exp)) = cached.as_ref()
                    && *exp > now + 300
                {
                    return Ok(Some(t.clone()));
                }
                let jwt = app_jwt(*app_id, private_key_pem, now)?;
                let r = self.http.post(
                    &format!(
                        "{}/app/installations/{installation_id}/access_tokens",
                        self.cfg.api
                    ),
                    &[
                        ("authorization", format!("Bearer {jwt}")),
                        ("accept", "application/vnd.github+json".into()),
                    ],
                    &json!({}),
                )?;
                let v = r.json()?;
                let token = v["token"]
                    .as_str()
                    .ok_or_else(|| ConnectorError::Host("no installation token in the response".into()))?
                    .to_string();
                let exp = iso_to_unix(s(&v, "expires_at")).unwrap_or(now + 3600);
                *cached = Some((token.clone(), exp));
                Ok(Some(token))
            }
        }
    }

    fn headers(&self) -> Result<Vec<(&'static str, String)>, ConnectorError> {
        let mut h = vec![
            ("accept", "application/vnd.github+json".to_string()),
            ("x-github-api-version", "2022-11-28".to_string()),
        ];
        if let Some(t) = self.token()? {
            h.push(("authorization", format!("Bearer {t}")));
        }
        Ok(h)
    }

    fn url(&self, repo: &RepoName, rest: &str) -> String {
        format!("{}/repos/{}/{}{rest}", self.cfg.api, repo.owner, repo.name)
    }

    fn all(&self, url: &str) -> Result<Vec<Value>, ConnectorError> {
        Ok(self.http.get_all(url, &self.headers()?)?)
    }

    fn comments(&self, repo: &RepoName, number: u64) -> Result<Vec<Comment>, ConnectorError> {
        Ok(self
            .all(&self.url(repo, &format!("/issues/{number}/comments?per_page=100")))?
            .iter()
            .map(comment)
            .collect())
    }
}

impl Connector for GitHub {
    fn host(&self) -> &str {
        &self.cfg.host
    }

    fn access(&self, repo: &RepoName) -> Result<HostAccess, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers()?)?.json()?;
        let visibility = match v["visibility"].as_str() {
            Some(x) => x.to_string(),
            None if v["private"].as_bool() == Some(false) => "public".into(),
            None => "private".into(),
        };
        let fork = v["fork"].as_bool().unwrap_or(false);
        if visibility == "public" {
            return Ok(HostAccess {
                visibility: ReadVisibility::Public,
                readers: Vec::new(),
                fork,
            });
        }
        // Direct, team and organisation-base collaborators with at least read access.
        let mut readers: Vec<String> = self
            .all(&self.url(
                repo,
                "/collaborators?affiliation=all&permission=pull&per_page=100",
            ))?
            .iter()
            .map(|c| s(c, "login").to_string())
            .filter(|l| !l.is_empty())
            .collect();
        if visibility == "internal" {
            // Internal repositories are readable by the enterprise; the organisation's members are
            // the part an organisation installation can see.
            readers.extend(
                self.all(&format!(
                    "{}/orgs/{}/members?per_page=100",
                    self.cfg.api, repo.owner
                ))?
                .iter()
                .map(|m| s(m, "login").to_string())
                .filter(|l| !l.is_empty()),
            );
        }
        readers.sort();
        readers.dedup();
        Ok(HostAccess {
            visibility: ReadVisibility::Listed,
            readers,
            fork,
        })
    }

    fn can_read(&self, repo: &RepoName, login: &str) -> Result<bool, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers()?)?.json()?;
        if v["visibility"].as_str() == Some("public") || v["private"].as_bool() == Some(false) {
            return Ok(true);
        }
        let url = self.url(
            repo,
            &format!("/collaborators/{}/permission", crate::percent_encode(login)),
        );
        match self.http.get(&url, &self.headers()?) {
            Ok(r) => {
                let p = r.json()?;
                Ok(matches!(
                    p["permission"].as_str(),
                    Some("admin" | "maintain" | "write" | "triage" | "read")
                ))
            }
            Err(crate::http::HttpError::Status { status: 404, .. }) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    fn default_branch(&self, repo: &RepoName) -> Result<String, ConnectorError> {
        let v = self.http.get(&self.url(repo, ""), &self.headers()?)?.json()?;
        v["default_branch"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| ConnectorError::Host(format!("{repo} has no default branch")))
    }

    fn refs(&self, repo: &RepoName) -> Result<Vec<HostRef>, ConnectorError> {
        let mut out: Vec<HostRef> = self
            .all(&self.url(repo, "/git/matching-refs/heads?per_page=100"))?
            .iter()
            .filter(|r| s(&r["object"], "type") == "commit")
            .map(|r| HostRef {
                name: s(r, "ref").to_string(),
                commit: s(&r["object"], "sha").to_string(),
            })
            .collect();
        out.sort();
        Ok(out)
    }

    fn pull_requests(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError> {
        // Newest updates first; stop at the first one older than `since`.
        let mut out = Vec::new();
        let mut next = Some(self.url(repo, "/pulls?state=all&sort=updated&direction=desc&per_page=100"));
        let headers = self.headers()?;
        while let Some(u) = next {
            let r = self.http.get(&u, &headers)?;
            let page = r.json()?;
            let items = page.as_array().cloned().unwrap_or_default();
            for v in &items {
                let updated = iso_to_unix(s(v, "updated_at")).unwrap_or(0);
                if since.is_some_and(|t| updated < t) {
                    return Ok(out);
                }
                out.push(v["number"].as_u64().unwrap_or(0));
            }
            next = r.next_page();
        }
        Ok(out)
    }

    fn pull_request(&self, repo: &RepoName, number: u64) -> Result<PullRequest, ConnectorError> {
        let v = self
            .http
            .get(&self.url(repo, &format!("/pulls/{number}")), &self.headers()?)?
            .json()?;
        let mut pr = pull_request_from(&v);
        pr.changed_files = self
            .all(&self.url(repo, &format!("/pulls/{number}/files?per_page=100")))?
            .iter()
            .map(|f| s(f, "filename").to_string())
            .collect();
        pr.reviews = self
            .all(&self.url(repo, &format!("/pulls/{number}/reviews?per_page=100")))?
            .iter()
            .map(review)
            .collect();
        let mut comments = self.comments(repo, number)?;
        comments.extend(
            self.all(&self.url(repo, &format!("/pulls/{number}/comments?per_page=100")))?
                .iter()
                .map(comment),
        );
        comments.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        pr.comments = comments;
        Ok(pr)
    }

    fn issues(&self, repo: &RepoName, since: Option<u64>) -> Result<Vec<u64>, ConnectorError> {
        let mut url = self.url(repo, "/issues?state=all&per_page=100");
        if let Some(t) = since {
            url.push_str(&format!("&since={}", crate::unix_to_iso(t)));
        }
        Ok(self
            .all(&url)?
            .iter()
            // The issues listing includes pull requests.
            .filter(|v| !v["pull_request"].is_object())
            .filter_map(|v| v["number"].as_u64())
            .collect())
    }

    fn issue(&self, repo: &RepoName, number: u64) -> Result<Issue, ConnectorError> {
        let v = self
            .http
            .get(&self.url(repo, &format!("/issues/{number}")), &self.headers()?)?
            .json()?;
        let mut issue = issue_from(&v);
        issue.comments = self.comments(repo, number)?;
        Ok(issue)
    }

    fn ci_jobs(&self, repo: &RepoName, commit: &str) -> Result<Vec<cerag_core::ci::Job>, ConnectorError> {
        let url = crate::ci::repository_url(&self.cfg.api, repo, false)?;
        let headers = self.headers()?;
        crate::ci::github(url.as_str(), commit, |url, storage| {
            Ok(self
                .http
                .ci_get(url, &headers, cerag_core::ci::INPUT_CAP, storage)?)
        })
    }

    fn fetch_auth(&self, repo: &RepoName) -> Result<FetchAuth, ConnectorError> {
        let url = format!("{}/{}/{}.git", self.cfg.git_base, repo.owner, repo.name);
        let header = self.token()?.map(|t| {
            format!(
                "Authorization: Basic {}",
                crate::base64_std(format!("x-access-token:{t}").as_bytes())
            )
        });
        Ok(FetchAuth {
            url,
            header,
            refspecs: vec![
                "+refs/heads/*:refs/heads/*".into(),
                "+refs/pull/*/head:refs/pull/*/head".into(),
            ],
            pull_ref: "refs/pull/{n}/head".into(),
        })
    }

    fn verify(&self, headers: &Headers, body: &[u8]) -> Result<Delivery, ConnectorError> {
        let secret = self
            .cfg
            .webhook_secret
            .as_deref()
            .ok_or_else(|| ConnectorError::Unauthorized("no webhook secret is configured".into()))?;
        let sig = headers
            .get("x-hub-signature-256")
            .map(String::as_str)
            .unwrap_or("");
        if !verify_signature(secret, body, sig) {
            return Err(ConnectorError::Unauthorized("bad webhook signature".into()));
        }
        let id = headers
            .get("x-github-delivery")
            .cloned()
            .ok_or_else(|| ConnectorError::BadRequest("no X-GitHub-Delivery".into()))?;
        let event = headers
            .get("x-github-event")
            .cloned()
            .ok_or_else(|| ConnectorError::BadRequest("no X-GitHub-Event".into()))?;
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

impl From<HttpError> for ConnectorError {
    fn from(e: HttpError) -> Self {
        match e {
            HttpError::RateLimited { retry_after_secs } => ConnectorError::RateLimited { retry_after_secs },
            HttpError::Status { status: 404, url, .. } => ConnectorError::NotFound(url),
            HttpError::Status {
                status: 401 | 403,
                url,
                body,
            } => ConnectorError::Unauthorized(format!("{url}: {body}")),
            other => ConnectorError::Host(other.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_verify_in_constant_time_and_reject_tampering() {
        // GitHub's documented example: secret "It's a Secret to Everybody", body "Hello, World!".
        let sig = "sha256=757107ea0eb2509fc211221cce984b8a37570b6d7586c22c46f4379c8b043e17";
        assert!(verify_signature(
            "It's a Secret to Everybody",
            b"Hello, World!",
            sig
        ));
        assert!(!verify_signature(
            "It's a Secret to Everybody",
            b"Hello, World?",
            sig
        ));
        assert!(!verify_signature("another secret", b"Hello, World!", sig));
        assert!(!verify_signature(
            "It's a Secret to Everybody",
            b"Hello, World!",
            "sha1=00"
        ));
    }

    #[test]
    fn push_and_pull_request_payloads_normalise() {
        let push = json!({
            "ref": "refs/heads/main", "before": "a".repeat(40), "after": "b".repeat(40), "forced": false,
            "commits": [{"id": "c1"}, {"id": "c2"}],
            "repository": {"full_name": "acme/shop"}
        });
        let e = events("github.com", "push", &push);
        assert!(matches!(&e[..], [Event::Push { ref_name, commits, .. }]
            if ref_name == "refs/heads/main" && commits.len() == 2));
        let pr = json!({
            "action": "synchronize", "number": 7,
            "pull_request": {"head": {"sha": "h"}, "base": {"ref": "main"}, "merged": false},
            "repository": {"full_name": "acme/shop"}
        });
        assert_eq!(
            events("github.com", "pull_request", &pr),
            vec![Event::PullRequest {
                repo: RepoName::new("github.com", "acme", "shop"),
                number: 7,
                action: "synchronize".into(),
                head: "h".into(),
                base_ref: "main".into(),
                merged: false
            }]
        );
        let c = json!({"issue": {"number": 3, "pull_request": {}}, "repository": {"full_name": "acme/shop"}});
        assert!(matches!(
            &events("github.com", "issue_comment", &c)[..],
            [Event::Discussion {
                number: 3,
                on_pull_request: true,
                ..
            }]
        ));
        assert!(events("github.com", "ping", &json!({"zen": "x"})).is_empty());
    }

    #[test]
    fn pull_requests_carry_state_links_and_caps() {
        let v = json!({
            "number": 9, "title": "Fix checkout", "body": format!("Fixes #4\n{}", "x".repeat(BODY_CAP)),
            "state": "closed", "merged_at": "2026-01-02T03:04:05Z", "merge_commit_sha": "m",
            "user": {"login": "dev"}, "author_association": "FIRST_TIME_CONTRIBUTOR",
            "base": {"ref": "main", "sha": "b"}, "head": {"ref": "fix", "sha": "h"},
            "labels": [{"name": "bug"}], "updated_at": "2026-01-02T03:04:05Z"
        });
        let pr = pull_request_from(&v);
        assert_eq!(pr.state, State::Merged);
        assert_eq!(pr.merge_commit.as_deref(), Some("m"));
        assert_eq!(pr.linked_issues, vec![4]);
        assert!(pr.body.is_truncated());
        assert_eq!(
            pr.author.association.trust(),
            cerag_core::trust::TrustClass::External
        );
        assert_eq!(pr.updated_at, 1_767_323_045);
    }
}
