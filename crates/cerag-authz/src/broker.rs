//! The credential broker (SEC-030, SEC-031; control C-46).
//!
//! Upstream credentials (registry passwords, code-host tokens) exist only here, in the control
//! plane: loaded from a secrets file only its owner can read, never logged, never placed in a
//! sandbox, a model context or a trace. Components that need to act upstream get a **grant**
//! instead: a short-lived token minted per operation, scoped to one repository and the fewest
//! permissions, signed with the broker's key. The grant is exchanged for the credential only by the
//! component that makes the upstream request (the registry mirror, a connector), never inside a
//! sandbox.
//!
//! Every mint is recorded in the audit list: operation, repository, permissions, expiry and an id.
//! No secret appears in it.

use crate::b64;
use ring::hmac;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;

/// Longest a grant may live, seconds.
pub const MAX_TTL: u64 = 900;

const WRITE_PREFIX: &str = "github-write:";
const WRITE_PERMISSIONS: [&str; 2] = ["contents:write", "pull_requests:write"];

/// Permissions a grant may carry.
pub const PERMISSIONS: &[&str] = &[
    "registry:read",
    "contents:read",
    "contents:write",
    "pull_requests:write",
    "issues:read",
    "checks:read",
];

/// An upstream credential. Its value never appears in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub enum Credential {
    /// HTTP Basic: user and password.
    Basic(String, String),
    /// A bearer token.
    Bearer(String),
}

impl std::fmt::Debug for Credential {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Credential::Basic(u, _) => write!(f, "Basic({u}, [redacted])"),
            Credential::Bearer(_) => write!(f, "Bearer([redacted])"),
        }
    }
}

impl Credential {
    /// The `Authorization` header value.
    pub fn header(&self) -> String {
        match self {
            Credential::Basic(u, p) => {
                // Standard base64 with padding, from the URL-safe encoder.
                let mut s: String = b64::encode(format!("{u}:{p}").as_bytes())
                    .chars()
                    .map(|c| match c {
                        '-' => '+',
                        '_' => '/',
                        c => c,
                    })
                    .collect();
                while !s.len().is_multiple_of(4) {
                    s.push('=');
                }
                format!("Basic {s}")
            }
            Credential::Bearer(t) => format!("Bearer {t}"),
        }
    }

    fn parse(text: &str) -> Option<Credential> {
        if let Some(rest) = text.strip_prefix("basic:") {
            let (u, p) = rest.split_once(':')?;
            return Some(Credential::Basic(u.into(), p.into()));
        }
        text.strip_prefix("bearer:").map(|t| Credential::Bearer(t.into()))
    }
}

/// What a grant allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// The operation it was minted for (`install`, `propose`, `fetch`).
    pub op: String,
    /// The repository.
    pub repo: String,
    /// Permissions.
    pub permissions: Vec<String>,
    /// The upstream whose credential it may be exchanged for (a secret's name), if any.
    pub upstream: Option<String>,
    /// Expiry, seconds since the Unix epoch.
    pub exp: u64,
    /// Id.
    pub jti: String,
}

/// An audit line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Minted {
    /// The grant, which holds no secret.
    pub grant: Grant,
    /// When, seconds since the Unix epoch.
    pub at: u64,
}

/// Why the broker refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// The token is malformed or its signature does not verify.
    Invalid,
    /// The token has expired.
    Expired,
    /// The grant does not cover the request.
    NotGranted(String),
    /// The request itself is not allowed (an unknown permission, a too-long life, no repository).
    BadRequest(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Invalid => write!(f, "invalid grant"),
            Refused::Expired => write!(f, "grant expired"),
            Refused::NotGranted(m) => write!(f, "not granted: {m}"),
            Refused::BadRequest(m) => write!(f, "refused: {m}"),
        }
    }
}

/// The broker.
pub struct Broker {
    key: hmac::Key,
    secrets: BTreeMap<String, Credential>,
    audit: Mutex<Vec<Minted>>,
}

impl std::fmt::Debug for Broker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Broker {{ secrets: {:?} }}",
            self.secrets.keys().collect::<Vec<_>>()
        )
    }
}

fn random(n: usize) -> Vec<u8> {
    let mut b = vec![0u8; n];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b).expect("system randomness");
    b
}

impl Broker {
    /// A broker over named credentials (`basic:USER:PASSWORD` or `bearer:TOKEN`), with a fresh key.
    pub fn new(secrets: impl IntoIterator<Item = (String, String)>) -> Result<Broker, String> {
        let mut map = BTreeMap::new();
        for (name, text) in secrets {
            let c = Credential::parse(&text)
                .ok_or_else(|| format!("secret {name}: expected basic:USER:PASSWORD or bearer:TOKEN"))?;
            map.insert(name, c);
        }
        Ok(Broker {
            key: hmac::Key::new(hmac::HMAC_SHA256, &random(32)),
            secrets: map,
            audit: Mutex::new(Vec::new()),
        })
    }

    /// A broker from a secrets file of `NAME=VALUE` lines, which only its owner may read.
    pub fn from_file(path: &Path) -> Result<Broker, String> {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if m.permissions().mode() & 0o077 != 0 {
            return Err(format!("{}: readable by others; chmod 600 it", path.display()));
        }
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let pairs = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .filter_map(|l| l.split_once('='))
            .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()));
        Broker::new(pairs.collect::<Vec<_>>())
    }

    /// The names of the credentials held (never their values).
    pub fn names(&self) -> Vec<&str> {
        self.secrets.keys().map(String::as_str).collect()
    }

    /// Mints a grant for one operation.
    pub fn mint(
        &self,
        op: &str,
        repo: &str,
        permissions: &[&str],
        upstream: Option<&str>,
        ttl: u64,
        now: u64,
    ) -> Result<String, Refused> {
        if upstream.is_some_and(|name| name.starts_with(WRITE_PREFIX)) {
            return Err(Refused::NotGranted("proposer-only credential".into()));
        }
        self.issue(op, repo, permissions, upstream, ttl, now)
    }

    fn issue(
        &self,
        op: &str,
        repo: &str,
        permissions: &[&str],
        upstream: Option<&str>,
        ttl: u64,
        now: u64,
    ) -> Result<String, Refused> {
        if repo.is_empty() || op.is_empty() {
            return Err(Refused::BadRequest(
                "an operation and a repository are required".into(),
            ));
        }
        if ttl == 0 || ttl > MAX_TTL {
            return Err(Refused::BadRequest(format!(
                "lifetime must be 1 to {MAX_TTL} seconds"
            )));
        }
        if permissions.is_empty() {
            return Err(Refused::BadRequest("at least one permission".into()));
        }
        if let Some(p) = permissions.iter().find(|p| !PERMISSIONS.contains(p)) {
            return Err(Refused::BadRequest(format!("unknown permission {p}")));
        }
        if let Some(u) = upstream
            && !self.secrets.contains_key(u)
        {
            return Err(Refused::BadRequest(format!("no credential named {u}")));
        }
        let grant = Grant {
            op: op.into(),
            repo: repo.into(),
            permissions: permissions.iter().map(|s| s.to_string()).collect(),
            upstream: upstream.map(str::to_string),
            exp: now + ttl,
            jti: b64::encode(&random(9)),
        };
        let claims = serde_json::to_vec(&grant).map_err(|e| Refused::BadRequest(e.to_string()))?;
        let body = b64::encode(&claims);
        let sig = hmac::sign(&self.key, body.as_bytes());
        self.audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(Minted { grant, at: now });
        Ok(format!("cgt1.{body}.{}", b64::encode(sig.as_ref())))
    }

    /// Verifies a grant.
    pub fn verify(&self, token: &str, now: u64) -> Result<Grant, Refused> {
        let rest = token.strip_prefix("cgt1.").ok_or(Refused::Invalid)?;
        let (body, sig) = rest.split_once('.').ok_or(Refused::Invalid)?;
        let sig = b64::decode(sig).ok_or(Refused::Invalid)?;
        hmac::verify(&self.key, body.as_bytes(), &sig).map_err(|_| Refused::Invalid)?;
        let grant: Grant = serde_json::from_slice(&b64::decode(body).ok_or(Refused::Invalid)?)
            .map_err(|_| Refused::Invalid)?;
        if now >= grant.exp {
            return Err(Refused::Expired);
        }
        Ok(grant)
    }

    /// Checks that a grant covers a permission on a repository.
    pub fn check(&self, token: &str, repo: &str, permission: &str, now: u64) -> Result<Grant, Refused> {
        let g = self.verify(token, now)?;
        if g.repo != repo {
            return Err(Refused::NotGranted(format!("granted for {}, not {repo}", g.repo)));
        }
        if !g.permissions.iter().any(|p| p == permission) {
            return Err(Refused::NotGranted(format!("{permission} not granted")));
        }
        Ok(g)
    }

    /// Exchanges a grant for an upstream credential: only for `registry:read` grants naming that
    /// upstream. Called by the mirror or a connector, outside any sandbox.
    pub fn credential(&self, token: &str, upstream: &str, now: u64) -> Result<Credential, Refused> {
        if upstream.starts_with(WRITE_PREFIX) {
            return Err(Refused::NotGranted("proposer-only credential".into()));
        }
        let g = self.verify(token, now)?;
        if g.upstream.as_deref() != Some(upstream) {
            return Err(Refused::NotGranted(format!("not granted for {upstream}")));
        }
        if !g
            .permissions
            .iter()
            .any(|p| p == "registry:read" || p == "contents:read")
        {
            return Err(Refused::NotGranted("no read permission".into()));
        }
        self.secrets
            .get(upstream)
            .cloned()
            .ok_or_else(|| Refused::NotGranted(format!("no credential named {upstream}")))
    }

    /// Grants minted so far.
    pub fn audit(&self) -> Vec<Minted> {
        self.audit.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// Credential broker endpoint for the isolated control-plane proposer.
///
/// Keep this instance and its secrets file outside the agent's account and environment.
pub struct ProposerBroker(Broker);

impl ProposerBroker {
    /// Opens the owner-only broker secrets file in the proposer process.
    pub fn from_file(path: &Path) -> Result<Self, String> {
        Broker::from_file(path).map(Self)
    }

    /// Issues a one-minute grant for the exact repository's configured write credential.
    pub fn grant(&self, repo: &str, now: u64) -> Result<String, Refused> {
        let upstream = format!("{WRITE_PREFIX}{repo}");
        if !matches!(self.0.secrets.get(&upstream), Some(Credential::Bearer(token)) if
            !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')))
        {
            return Err(Refused::NotGranted("no valid repository write credential".into()));
        }
        self.0
            .issue("propose", repo, &WRITE_PERMISSIONS, Some(&upstream), 60, now)
    }

    /// Exchanges a matching, unexpired proposer grant immediately before an upstream operation.
    pub fn credential(
        &self,
        token: &str,
        repo: &str,
        permission: &str,
        now: u64,
    ) -> Result<Credential, Refused> {
        if !WRITE_PERMISSIONS.contains(&permission) {
            return Err(Refused::NotGranted("unsupported proposer permission".into()));
        }
        let grant = self.0.check(token, repo, permission, now)?;
        let upstream = format!("{WRITE_PREFIX}{repo}");
        if grant.op != "propose" || grant.upstream.as_deref() != Some(&upstream) {
            return Err(Refused::NotGranted("wrong proposer grant".into()));
        }
        self.0.secrets.get(&upstream).cloned().ok_or(Refused::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broker() -> Broker {
        Broker::new([
            ("pypi-internal".to_string(), "basic:ci:s3cret-pw".to_string()),
            ("github".to_string(), "bearer:ghs_supersecret".to_string()),
        ])
        .unwrap()
    }

    #[test]
    fn grants_are_scoped_short_lived_and_signed() {
        let b = broker();
        let t = b
            .mint(
                "install",
                "acme/web",
                &["registry:read"],
                Some("pypi-internal"),
                300,
                1000,
            )
            .unwrap();
        assert!(
            !t.contains("s3cret") && !t.contains("ghs_"),
            "a grant holds no secret"
        );
        assert_eq!(
            b.check(&t, "acme/web", "registry:read", 1100).unwrap().op,
            "install"
        );
        assert!(
            matches!(
                b.check(&t, "acme/api", "registry:read", 1100),
                Err(Refused::NotGranted(_))
            ),
            "another repository"
        );
        assert!(
            matches!(
                b.check(&t, "acme/web", "contents:write", 1100),
                Err(Refused::NotGranted(_))
            ),
            "another permission"
        );
        assert_eq!(b.verify(&t, 1300), Err(Refused::Expired));
        let forged = t.replace("cgt1.", "cgt1.x");
        assert_eq!(b.verify(&forged, 1100), Err(Refused::Invalid));
        assert_eq!(
            broker().verify(&t, 1100),
            Err(Refused::Invalid),
            "another broker's key"
        );
        assert!(
            b.mint("install", "acme/web", &["registry:read"], None, MAX_TTL + 1, 0)
                .is_err()
        );
        assert!(b.mint("install", "acme/web", &["admin"], None, 60, 0).is_err());
        assert!(b.mint("install", "", &["registry:read"], None, 60, 0).is_err());
    }

    #[test]
    fn credentials_go_only_to_the_named_upstream() {
        let b = broker();
        let t = b
            .mint(
                "install",
                "acme/web",
                &["registry:read"],
                Some("pypi-internal"),
                60,
                0,
            )
            .unwrap();
        let c = b.credential(&t, "pypi-internal", 10).unwrap();
        assert_eq!(c.header(), "Basic Y2k6czNjcmV0LXB3");
        assert!(
            !format!("{c:?} {b:?}").contains("s3cret"),
            "never in debug output"
        );
        assert!(b.credential(&t, "github", 10).is_err());
        let w = b
            .mint(
                "propose",
                "acme/web",
                &["pull_requests:write"],
                Some("github"),
                60,
                0,
            )
            .unwrap();
        assert!(
            b.credential(&w, "github", 10).is_err(),
            "write grants are checked by the connector, not exchanged here"
        );
        let audit = serde_json::to_string(&b.audit()).unwrap();
        assert!(audit.contains("acme/web") && !audit.contains("s3cret") && !audit.contains("ghs_"));
    }

    #[test]
    fn repository_write_secret_cannot_be_exchanged_by_read_broker() {
        let upstream = "github-write:acme/web";
        let broker = Broker::new([(upstream.into(), "bearer:offline_fixture".into())]).unwrap();
        assert!(
            broker
                .mint("propose", "acme/web", &WRITE_PERMISSIONS, Some(upstream), 60, 0)
                .is_err()
        );
        assert!(
            broker
                .mint("fetch", "acme/web", &["contents:read"], Some(upstream), 60, 0)
                .is_err()
        );
        let internal = broker
            .issue("fetch", "acme/web", &["contents:read"], Some(upstream), 60, 0)
            .unwrap();
        assert!(broker.credential(&internal, upstream, 0).is_err());
        let proposer = ProposerBroker(broker);
        let grant = proposer.grant("acme/web", 7).unwrap();
        assert!(
            proposer
                .credential(&grant, "acme/web", "contents:write", 66)
                .is_ok()
        );
        assert!(
            proposer
                .credential(&grant, "acme/db", "contents:write", 66)
                .is_err()
        );
        assert!(
            proposer
                .credential(&grant, "acme/web", "contents:write", 67)
                .is_err()
        );
        assert!(proposer.grant("acme/db", 7).is_err());
    }

    #[test]
    fn the_secrets_file_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("secrets");
        std::fs::write(&p, "# upstreams\npypi-internal=basic:ci:pw\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(Broker::from_file(&p).unwrap_err().contains("chmod 600"));
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(Broker::from_file(&p).unwrap().names(), ["pypi-internal"]);
    }
}
