//! A fake GitHub for the pipeline tests: the REST endpoints the connector reads, backed by a real bare
//! Git repository that a working clone pushes to, plus webhook payload builders signed like GitHub's.
//!
//! It answers conditional requests (`ETag`, `304`), pages listings two items at a time with `Link`
//! headers, can be told to rate-limit the next request, and checks App tokens.

#![allow(dead_code)]

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Items per listing page.
pub const PAGE: usize = 2;

/// What the host knows besides Git.
#[derive(Default)]
pub struct Model {
    /// Pull requests by number (REST objects).
    pub pulls: BTreeMap<u64, Value>,
    /// Pull-request files by number.
    pub files: BTreeMap<u64, Vec<String>>,
    /// Reviews by pull-request number.
    pub reviews: BTreeMap<u64, Vec<Value>>,
    /// Issues by number (REST objects; pull requests are added with a `pull_request` key, as GitHub does).
    pub issues: BTreeMap<u64, Value>,
    /// Conversation comments by issue or pull-request number.
    pub comments: BTreeMap<u64, Vec<Value>>,
    /// Canned answers by exact path (GitLab tests); arrays are paged.
    pub canned: BTreeMap<String, Value>,
    /// Read permissions by `owner/name` (BP-24). A repository without an entry answers as before.
    pub access: BTreeMap<String, Acl>,
    /// Teams by `org/slug`: their members.
    pub teams: BTreeMap<String, Vec<String>>,
    /// Organisation members by organisation.
    pub members: BTreeMap<String, Vec<String>>,
    /// Repositories that no longer exist (`owner/name`): every request about them is a `404`.
    pub deleted: std::collections::BTreeSet<String>,
}

/// A repository's permissions on the fake host.
#[derive(Debug, Clone, Default)]
pub struct Acl {
    /// `public`, `private` or `internal`.
    pub visibility: String,
    /// Direct collaborators with read access or more.
    pub collaborators: Vec<String>,
    /// Teams (`org/slug`) with read access.
    pub teams: Vec<String>,
    /// A fork.
    pub fork: bool,
}

impl Model {
    /// The host's own answer: may `login` read `owner/name`? The ground truth of the parity suite.
    pub fn can_read(&self, login: Option<&str>, full: &str) -> bool {
        if self.deleted.contains(full) {
            return false;
        }
        let Some(acl) = self.access.get(full) else {
            return false;
        };
        if acl.visibility == "public" {
            return true;
        }
        let Some(login) = login else { return false };
        let org = full.split('/').next().unwrap_or("");
        acl.collaborators.iter().any(|c| c.eq_ignore_ascii_case(login))
            || acl.teams.iter().any(|t| {
                self.teams
                    .get(t)
                    .is_some_and(|m| m.iter().any(|x| x.eq_ignore_ascii_case(login)))
            })
            || acl.visibility == "internal"
                && self
                    .members
                    .get(org)
                    .is_some_and(|m| m.iter().any(|x| x.eq_ignore_ascii_case(login)))
    }

    /// Everyone with read access through collaborators and teams (GitHub's `affiliation=all`).
    fn collaborators(&self, full: &str) -> Vec<String> {
        let Some(acl) = self.access.get(full) else {
            return Vec::new();
        };
        let mut v: Vec<String> = acl.collaborators.clone();
        for t in &acl.teams {
            v.extend(self.teams.get(t).cloned().unwrap_or_default());
        }
        v.sort();
        v.dedup();
        v
    }
}

/// A running fake host.
pub struct FakeHost {
    /// `http://127.0.0.1:PORT`.
    pub api: String,
    /// The directory of bare repositories: `<git_root>/<owner>/<name>.git`.
    pub git_root: PathBuf,
    /// The model.
    pub model: Arc<Mutex<Model>>,
    /// Requests served.
    pub requests: Arc<AtomicU64>,
    /// `304`s served.
    pub not_modified: Arc<AtomicU64>,
    /// Rate-limit the next request.
    pub rate_limit_next: Arc<AtomicBool>,
    /// Paths requested, in order.
    pub log: Arc<Mutex<Vec<String>>>,
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=dev",
            "-c",
            "user.email=dev@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args([
            "-c",
            "protocol.file.allow=always",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn write(root: &Path, rel: &str, body: &str) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

/// A bare host repository `owner/name` and a working clone of it.
pub struct HostRepo {
    /// The bare repository.
    pub bare: PathBuf,
    /// The working clone.
    pub work: PathBuf,
}

impl HostRepo {
    /// Commits everything in the working clone and pushes `branch`. Returns the commit.
    pub fn commit_and_push(&self, branch: &str, message: &str) -> String {
        git(&self.work, &["add", "-A"]);
        git(&self.work, &["commit", "-q", "--allow-empty", "-m", message]);
        git(
            &self.work,
            &["push", "-q", "-f", "origin", &format!("HEAD:refs/heads/{branch}")],
        );
        git(&self.work, &["rev-parse", "HEAD"])
    }

    /// Points the host's pull-request ref at `commit`.
    pub fn set_pull_ref(&self, number: u64, commit: &str) {
        git(
            &self.bare,
            &["update-ref", &format!("refs/pull/{number}/head"), commit],
        );
    }

    /// The host's commit for a ref.
    pub fn rev(&self, r: &str) -> String {
        git(&self.bare, &["rev-parse", r])
    }
}

impl FakeHost {
    /// Starts a fake host with an empty model.
    pub fn start(dir: &Path) -> FakeHost {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let host = FakeHost {
            api: format!("http://{addr}"),
            git_root: dir.join("host"),
            model: Arc::default(),
            requests: Arc::default(),
            not_modified: Arc::default(),
            rate_limit_next: Arc::default(),
            log: Arc::default(),
        };
        let shared = (
            host.git_root.clone(),
            host.model.clone(),
            host.requests.clone(),
            host.not_modified.clone(),
            host.rate_limit_next.clone(),
            host.log.clone(),
            host.api.clone(),
        );
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let s = shared.clone();
                std::thread::spawn(move || serve(stream, s));
            }
        });
        host
    }

    /// Creates `owner/name` with an initial commit on `main` from `files`.
    pub fn repo(&self, dir: &Path, owner: &str, name: &str, files: &[(&str, &str)]) -> HostRepo {
        let bare = self.git_root.join(owner).join(format!("{name}.git"));
        std::fs::create_dir_all(&bare).unwrap();
        git(&bare, &["init", "-q", "--bare", "-b", "main"]);
        let work = dir.join(format!("work-{owner}-{name}"));
        std::fs::create_dir_all(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
        for (p, b) in files {
            write(&work, p, b);
        }
        let r = HostRepo { bare, work };
        r.commit_and_push("main", "initial");
        r
    }

    /// Adds or replaces a pull request.
    pub fn set_pull(&self, number: u64, v: Value, files: Vec<String>) {
        let mut m = self.model.lock().unwrap();
        let mut issue = v.clone();
        issue["pull_request"] = json!({});
        m.issues.insert(number, issue);
        m.pulls.insert(number, v);
        m.files.insert(number, files);
    }

    /// Sets a repository's permissions.
    pub fn set_access(&self, owner: &str, name: &str, acl: Acl) {
        self.model
            .lock()
            .unwrap()
            .access
            .insert(format!("{owner}/{name}"), acl);
    }

    /// Changes a repository's permissions in place.
    pub fn edit_access(&self, full: &str, f: impl FnOnce(&mut Acl)) {
        f(self
            .model
            .lock()
            .unwrap()
            .access
            .get_mut(full)
            .expect("known repository"));
    }

    /// Sets a team's members.
    pub fn set_team(&self, team: &str, members: &[&str]) {
        self.model
            .lock()
            .unwrap()
            .teams
            .insert(team.into(), members.iter().map(|s| s.to_string()).collect());
    }

    /// Sets an organisation's members.
    pub fn set_members(&self, org: &str, members: &[&str]) {
        self.model
            .lock()
            .unwrap()
            .members
            .insert(org.into(), members.iter().map(|s| s.to_string()).collect());
    }

    /// The host's answer to "may `login` read `owner/name`?".
    pub fn can_read(&self, login: Option<&str>, full: &str) -> bool {
        self.model.lock().unwrap().can_read(login, full)
    }

    /// Adds or replaces an issue.
    pub fn set_issue(&self, number: u64, v: Value) {
        self.model.lock().unwrap().issues.insert(number, v);
    }

    /// Adds a comment.
    pub fn add_comment(&self, number: u64, v: Value) {
        self.model
            .lock()
            .unwrap()
            .comments
            .entry(number)
            .or_default()
            .push(v);
    }
}

/// A pull request REST object.
pub fn pull(
    number: u64,
    state: &str,
    head: (&str, &str),
    base: (&str, &str),
    body: &str,
    updated: &str,
) -> Value {
    json!({
        "number": number, "title": format!("Change {number}"), "body": body, "state": state,
        "merged_at": Value::Null, "merge_commit_sha": Value::Null,
        "user": {"login": "dev"}, "author_association": "MEMBER",
        "head": {"ref": head.0, "sha": head.1}, "base": {"ref": base.0, "sha": base.1},
        "labels": [], "updated_at": updated
    })
}

/// An issue REST object.
pub fn issue(number: u64, title: &str, body: &str, association: &str, updated: &str) -> Value {
    json!({
        "number": number, "title": title, "body": body, "state": "open",
        "user": {"login": format!("user{number}")}, "author_association": association,
        "labels": [{"name": "bug"}], "updated_at": updated
    })
}

/// A comment REST object.
pub fn comment(id: u64, login: &str, association: &str, body: &str, created: &str) -> Value {
    json!({
        "id": id, "user": {"login": login}, "author_association": association,
        "body": body, "created_at": created
    })
}

type Shared = (
    PathBuf,
    Arc<Mutex<Model>>,
    Arc<AtomicU64>,
    Arc<AtomicU64>,
    Arc<AtomicBool>,
    Arc<Mutex<Vec<String>>>,
    String,
);

fn respond(out: &mut TcpStream, code: u16, headers: &[(String, String)], body: &[u8]) {
    let reason = match code {
        200 => "OK",
        201 => "Created",
        304 => "Not Modified",
        401 => "Unauthorized",
        403 => "Forbidden",
        _ => "Not Found",
    };
    let mut h = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str("\r\n");
    let _ = out.write_all(h.as_bytes());
    let _ = out.write_all(body);
    let _ = out.flush();
}

fn refs(bare: &Path) -> Value {
    if !bare.exists() {
        return json!([]);
    }
    let out = git(
        bare,
        &["for-each-ref", "--format=%(refname) %(objectname)", "refs/heads"],
    );
    Value::Array(
        out.lines()
            .filter_map(|l| l.split_once(' '))
            .map(|(r, sha)| json!({"ref": r, "object": {"type": "commit", "sha": sha}}))
            .collect(),
    )
}

fn serve(stream: TcpStream, s: Shared) {
    let (git_root, model, requests, not_modified, rate_limit, log, api) = s;
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut out = stream;
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, target) = (
        parts.next().unwrap_or("").to_string(),
        parts.next().unwrap_or("").to_string(),
    );
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).unwrap_or(0) == 0 {
            return;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    let _ = reader.read_exact(&mut body);
    requests.fetch_add(1, Ordering::Relaxed);
    log.lock().unwrap().push(target.clone());
    if rate_limit.swap(false, Ordering::Relaxed) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        respond(
            &mut out,
            403,
            &[
                ("x-ratelimit-remaining".into(), "0".into()),
                ("x-ratelimit-reset".into(), (now + 1).to_string()),
            ],
            b"{\"message\":\"API rate limit exceeded\"}",
        );
        return;
    }
    let (path, query) = target.split_once('?').unwrap_or((&target, ""));
    let page: usize = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("page="))
        .and_then(|p| p.parse().ok())
        .unwrap_or(1);
    let seg: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let m = model.lock().unwrap();
    let canned = m.canned.get(path).cloned();
    if let ["repos", o, r, ..] = seg.as_slice()
        && m.deleted.contains(&format!("{o}/{r}"))
    {
        drop(m);
        respond(&mut out, 404, &[], b"{\"message\":\"Not Found\"}");
        return;
    }
    let (value, paged): (Option<Value>, bool) = match (method.as_str(), seg.as_slice()) {
        ("GET", _) if canned.is_some() => {
            let paged = canned.as_ref().is_some_and(Value::is_array);
            (canned, paged)
        }
        ("POST", ["app", "installations", _, "access_tokens"]) => {
            let ok = headers
                .get("authorization")
                .is_some_and(|a| a.starts_with("Bearer ") && a.matches('.').count() == 2);
            if !ok {
                respond(&mut out, 401, &[], b"{}");
                return;
            }
            let token = json!({"token": "ghs_installation_token", "expires_at": "2099-01-01T00:00:00Z"});
            respond(&mut out, 201, &[], token.to_string().as_bytes());
            return;
        }
        ("GET", ["repos", o, r]) => match m.access.get(&format!("{o}/{r}")) {
            Some(acl) => (
                Some(json!({"default_branch": "main", "visibility": acl.visibility,
                    "private": acl.visibility != "public", "fork": acl.fork, "owner": {"login": o}})),
                false,
            ),
            None => (Some(json!({"default_branch": "main"})), false),
        },
        ("GET", ["repos", o, r, "collaborators"]) => {
            let full = format!("{o}/{r}");
            let v: Vec<Value> = m
                .collaborators(&full)
                .into_iter()
                .map(|l| json!({"login": l, "permissions": {"pull": true}}))
                .collect();
            (m.access.contains_key(&full).then_some(Value::Array(v)), true)
        }
        ("GET", ["repos", o, r, "collaborators", login, "permission"]) => {
            let full = format!("{o}/{r}");
            let p = if m
                .collaborators(&full)
                .iter()
                .any(|c| c.eq_ignore_ascii_case(login))
            {
                "read"
            } else {
                "none"
            };
            (
                m.access.contains_key(&full).then(|| json!({"permission": p})),
                false,
            )
        }
        ("GET", ["orgs", o, "members"]) => (
            Some(Value::Array(
                m.members
                    .get(*o)
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|l| json!({"login": l}))
                    .collect(),
            )),
            true,
        ),
        ("GET", ["repos", o, r, "git", "matching-refs", "heads"]) => {
            (Some(refs(&git_root.join(o).join(format!("{r}.git")))), true)
        }
        ("GET", ["repos", _, _, "pulls"]) => {
            let mut v: Vec<Value> = m.pulls.values().cloned().collect();
            v.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()));
            (Some(Value::Array(v)), true)
        }
        ("GET", ["repos", _, _, "pulls", n]) => {
            (n.parse().ok().and_then(|n: u64| m.pulls.get(&n).cloned()), false)
        }
        ("GET", ["repos", _, _, "pulls", n, "files"]) => (
            n.parse::<u64>().ok().map(|n| {
                Value::Array(
                    m.files
                        .get(&n)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(|f| json!({"filename": f}))
                        .collect(),
                )
            }),
            true,
        ),
        ("GET", ["repos", _, _, "pulls", n, "reviews"]) => (
            n.parse::<u64>()
                .ok()
                .map(|n| Value::Array(m.reviews.get(&n).cloned().unwrap_or_default())),
            true,
        ),
        ("GET", ["repos", _, _, "pulls", _, "comments"]) => (Some(json!([])), true),
        ("GET", ["repos", _, _, "issues"]) => {
            let since = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("since="))
                .unwrap_or("");
            let v: Vec<Value> = m
                .issues
                .values()
                .filter(|i| i["updated_at"].as_str().unwrap_or("") >= since)
                .cloned()
                .collect();
            (Some(Value::Array(v)), true)
        }
        ("GET", ["repos", _, _, "issues", n]) => {
            (n.parse().ok().and_then(|n: u64| m.issues.get(&n).cloned()), false)
        }
        ("GET", ["repos", _, _, "issues", n, "comments"]) => (
            n.parse::<u64>()
                .ok()
                .map(|n| Value::Array(m.comments.get(&n).cloned().unwrap_or_default())),
            true,
        ),
        _ => (None, false),
    };
    drop(m);
    let Some(mut value) = value else {
        respond(&mut out, 404, &[], b"{\"message\":\"Not Found\"}");
        return;
    };
    let mut extra = Vec::new();
    if paged && let Value::Array(items) = &value {
        let start = (page - 1) * PAGE;
        let chunk: Vec<Value> = items.iter().skip(start).take(PAGE).cloned().collect();
        if start + PAGE < items.len() {
            let mut params: Vec<String> = query
                .split('&')
                .filter(|kv| !kv.is_empty() && !kv.starts_with("page="))
                .map(String::from)
                .collect();
            params.push(format!("page={}", page + 1));
            let next = format!("{path}?{}", params.join("&"));
            extra.push(("link".to_string(), format!("<{api}{next}>; rel=\"next\"")));
        }
        value = Value::Array(chunk);
    }
    let bytes = value.to_string().into_bytes();
    let etag = format!("\"{}\"", blake3::hash(&bytes).to_hex());
    if headers.get("if-none-match") == Some(&etag) {
        not_modified.fetch_add(1, Ordering::Relaxed);
        respond(&mut out, 304, &[("etag".into(), etag)], b"");
        return;
    }
    extra.push(("etag".into(), etag));
    extra.push(("content-type".into(), "application/json".into()));
    respond(&mut out, 200, &extra, &bytes);
}

/// A GitHub push payload.
pub fn push_payload(owner: &str, name: &str, branch: &str, before: &str, after: &str) -> Value {
    json!({
        "ref": format!("refs/heads/{branch}"), "before": before, "after": after, "forced": false,
        "commits": [{"id": after}], "repository": {"full_name": format!("{owner}/{name}")}
    })
}

/// A GitHub pull_request payload.
pub fn pull_payload(owner: &str, name: &str, action: &str, number: u64, head: &str, base_ref: &str) -> Value {
    json!({
        "action": action, "number": number,
        "pull_request": {"number": number, "head": {"sha": head}, "base": {"ref": base_ref}, "merged": false},
        "repository": {"full_name": format!("{owner}/{name}")}
    })
}

/// Signed webhook headers for `body`.
pub fn signed(secret: &str, event: &str, delivery: &str, body: &[u8]) -> BTreeMap<String, String> {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    let sig: String = mac
        .finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    [
        ("x-github-event".to_string(), event.to_string()),
        ("x-github-delivery".to_string(), delivery.to_string()),
        ("x-hub-signature-256".to_string(), format!("sha256={sig}")),
        ("content-type".to_string(), "application/json".to_string()),
    ]
    .into_iter()
    .collect()
}

/// A GitHub event payload about a repository (`member`, `repository`, `team` with a repository).
pub fn repo_event_payload(owner: &str, name: &str, action: &str) -> Value {
    json!({"action": action, "repository": {"full_name": format!("{owner}/{name}"), "owner": {"login": owner}},
        "organization": {"login": owner}})
}

/// A GitHub organisation-level event payload (`membership`, `organization`, `team` without one).
pub fn org_event_payload(org: &str, action: &str) -> Value {
    json!({"action": action, "organization": {"login": org}, "team": {"slug": "core"}})
}
