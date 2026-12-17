//! Provider signatures are checked over the original bytes, before decoding the command.

use super::Result;
use cerag_connectors::github::verify_signature;
use serde_json::Value;
use std::collections::BTreeMap;

/// Normalized provider event with an identity and untrusted task context.
pub struct Request {
    /// Install-scoped delivery identity for deduplication.
    pub source: String,
    /// Stable sender ID to map through trusted installation configuration.
    pub identity: String,
    /// Canonical destination repository.
    pub repository: String,
    /// Task category requested by the sender.
    pub category: String,
    /// Untrusted description to pass to the managed controller.
    pub task: String,
    /// GitHub issue number, if the source is a ticket.
    pub issue: Option<u64>,
}

/// Authenticate a GitHub delivery and extract an explicit issue command.
pub fn github(body: &[u8], signature: &str, event: &str, secret: &str) -> Result<Option<(String, Request)>> {
    if secret.is_empty() || !verify_signature(secret, body, signature) {
        return Err("invalid GitHub signature".into());
    }
    if event != "issue_comment" {
        return Ok(None);
    }
    let payload: Value = serde_json::from_slice(body).map_err(|_| "invalid GitHub payload")?;
    if payload["action"] != "created" || payload["issue"].get("pull_request").is_some() {
        return Ok(None);
    }
    let Some(category) = payload["comment"]["body"]
        .as_str()
        .and_then(|body| body.trim().strip_prefix("/cerag run "))
    else {
        return Ok(None);
    };
    let number = |value: &Value| {
        value
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("missing GitHub numeric identifier")
    };
    let installation = number(&payload["installation"]["id"])?;
    let comment = number(&payload["comment"]["id"])?;
    let sender = number(&payload["sender"]["id"])?;
    if number(&payload["comment"]["user"]["id"])? != sender || payload["sender"]["type"] != "User" {
        return Err("GitHub command must come from a human comment author".into());
    }
    let title = payload["issue"]["title"]
        .as_str()
        .ok_or("missing GitHub issue title")?;
    let ordinary_body = payload["issue"]["body"].as_str().unwrap_or("");
    let repository = payload["repository"]["full_name"]
        .as_str()
        .ok_or("missing GitHub repository")?;
    let mut request = request(
        format!("github:{installation}:{comment}"),
        sender.to_string(),
        repository,
        category.trim(),
        format!("{title}\n\n{ordinary_body}"),
    )?;
    request.issue = Some(number(&payload["issue"]["number"])?);
    Ok(Some((installation.to_string(), request)))
}

/// Authenticate the Slack invocation and extract its scoped command.
pub fn slack(
    body: &[u8],
    signature: &str,
    timestamp: &str,
    now: i64,
    secret: &str,
) -> Result<(String, Request)> {
    let sent = timestamp.parse::<i64>().map_err(|_| "invalid Slack timestamp")?;
    if secret.is_empty() || now.abs_diff(sent) > 300 {
        return Err("stale Slack request".into());
    }
    let signature = signature.strip_prefix("v0=").ok_or("invalid Slack signature")?;
    let message = [b"v0:".as_slice(), timestamp.as_bytes(), b":", body].concat();
    if !verify_signature(secret, &message, &format!("sha256={signature}")) {
        return Err("invalid Slack signature".into());
    }
    let mut values = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        if values.insert(key, value).is_some() {
            return Err("duplicate Slack parameter".into());
        }
    }
    let field = |key: &str| {
        values
            .get(key)
            .map(|v| v.as_ref())
            .filter(|v| !v.is_empty())
            .ok_or("missing Slack parameter")
    };
    if field("command")? != "/cerag" {
        return Err("unknown Slack command".into());
    }
    let team = field("team_id")?;
    let text = field("text")?.trim();
    let mut fields = text.splitn(4, char::is_whitespace);
    if fields.next() != Some("run") {
        return Err("usage: /cerag run owner/repository task-type task".into());
    }
    let repository = fields.next().ok_or("missing repository")?;
    let category = fields.next().ok_or("missing task type")?;
    let task = fields.next().ok_or("missing task text")?;
    let user = field("user_id")?;
    let invocation = field("trigger_id")?;
    Ok((
        team.into(),
        request(
            format!("slack:{team}:{invocation}"),
            user.into(),
            repository,
            category,
            task.trim().into(),
        )?,
    ))
}

fn request(
    source: String,
    identity: String,
    repository: &str,
    category: &str,
    task: String,
) -> Result<Request> {
    let valid = |s: &str| {
        !s.is_empty()
            && s.len() <= 100
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && !matches!(s, "." | "..")
    };
    let repo = repository.split('/').collect::<Vec<_>>();
    if repo.len() != 2
        || !repo.iter().all(|s| valid(s))
        || !valid(category)
        || task.trim().is_empty()
        || task.len() > 16_384
        || source.len() > 512
    {
        return Err("invalid repository, category, or task".into());
    }
    Ok(Request {
        source,
        identity,
        repository: repository.to_ascii_lowercase(),
        category: category.into(),
        task,
        issue: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hmac::{Hmac, Mac};
    use sha2::Sha256;

    fn signature(prefix: &str, bytes: &[u8]) -> String {
        let mut mac = Hmac::<Sha256>::new_from_slice(b"test-secret").unwrap();
        mac.update(bytes);
        let hex = mac
            .finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        format!("{prefix}={hex}")
    }

    #[test]
    fn github_requires_original_signed_bytes_and_an_issue_command() {
        let raw = br#"{"action":"created","installation":{"id":17},"sender":{"id":12,"type":"User"},"repository":{"full_name":"Acme/Lib"},"issue":{"number":42,"title":"Update README"},"comment":{"id":22,"body":"/cerag run docs","user":{"id":12}}}"#;
        let signature = signature("sha256", raw);
        let (scope, request) = github(raw, &signature, "issue_comment", "test-secret")
            .unwrap()
            .unwrap();
        assert_eq!(scope, "17");
        assert_eq!(request.source, "github:17:22");
        assert_eq!(request.issue, Some(42));
        assert_eq!(request.repository, "acme/lib");
        assert!(
            github(raw, &signature, "pull_request", "test-secret")
                .unwrap()
                .is_none()
        );
        assert!(github(b"tampered", &signature, "issue_comment", "test-secret").is_err());
    }

    #[test]
    fn slack_authenticates_invocation_and_rejects_stale_requests() {
        let body = b"command=%2Fcerag&team_id=T1&user_id=U2&trigger_id=invocation&text=run+acme%2Flib+docs+Update+README";
        let signature = signature("v0", &[b"v0:900:".as_slice(), body].concat());
        let (scope, request) = slack(body, &signature, "900", 910, "test-secret").unwrap();
        assert_eq!(scope, "T1");
        assert_eq!(request.source, "slack:T1:invocation");
        assert_eq!(request.task, "Update README");
        assert!(slack(body, &signature, "900", 1201, "test-secret").is_err());
        assert!(slack(body, &signature, "901", 910, "test-secret").is_err());
    }

    #[test]
    fn github_ignores_pull_request_comments_and_refuses_bots() {
        let signed = |raw: &str| {
            let sig = signature("sha256", raw.as_bytes());
            github(raw.as_bytes(), &sig, "issue_comment", "test-secret")
        };
        let pull = r#"{"action":"created","installation":{"id":1},"sender":{"id":2,"type":"User"},"repository":{"full_name":"acme/lib"},"issue":{"number":3,"title":"t","pull_request":{}},"comment":{"id":4,"body":"/cerag run docs","user":{"id":2}}}"#;
        assert!(signed(pull).unwrap().is_none());
        let edited = pull
            .replace("\"created\"", "\"edited\"")
            .replace(",\"pull_request\":{}", "");
        assert!(signed(&edited).unwrap().is_none());
        let bot = r#"{"action":"created","installation":{"id":1},"sender":{"id":2,"type":"Bot"},"repository":{"full_name":"acme/lib"},"issue":{"number":3,"title":"t"},"comment":{"id":4,"body":"/cerag run docs","user":{"id":2}}}"#;
        assert!(signed(bot).is_err());
        let other_author = bot
            .replace("\"Bot\"", "\"User\"")
            .replace("\"user\":{\"id\":2}", "\"user\":{\"id\":9}");
        assert!(signed(&other_author).is_err());
        let chatter = bot
            .replace("\"Bot\"", "\"User\"")
            .replace("/cerag run docs", "thanks!");
        assert!(signed(&chatter).unwrap().is_none());
        assert!(
            github(pull.as_bytes(), "sha256=00", "issue_comment", "").is_err(),
            "an empty secret never verifies"
        );
    }

    #[test]
    fn slack_refuses_duplicate_fields_and_malformed_scope() {
        let call = |body: &str| {
            let sig = signature("v0", &[b"v0:900:".as_slice(), body.as_bytes()].concat());
            slack(body.as_bytes(), &sig, "900", 900, "test-secret")
        };
        let base = "command=%2Fcerag&team_id=T1&user_id=U2&trigger_id=t";
        assert!(call(&format!("{base}&text=run+acme%2Flib+docs+Fix")).is_ok());
        assert!(
            call(&format!("{base}&user_id=U3&text=run+acme%2Flib+docs+Fix")).is_err(),
            "duplicate user"
        );
        for text in [
            "run+acme%2F..+docs+Fix",
            "run+acme+docs+Fix",
            "run+acme%2Flib%2Fx+docs+Fix",
            "run+acme%2Flib+docs%2A+Fix",
            "run+acme%2Flib+docs",
            "go+acme%2Flib+docs+Fix",
        ] {
            assert!(call(&format!("{base}&text={text}")).is_err(), "{text}");
        }
        assert!(
            call("command=%2Fother&team_id=T1&user_id=U2&trigger_id=t&text=run+acme%2Flib+docs+Fix").is_err()
        );
    }
}
