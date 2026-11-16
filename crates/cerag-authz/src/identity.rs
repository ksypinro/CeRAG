//! Identity mapping (SEC-020, TOOL-044, SEC-084): a validated token becomes a user, a service or an
//! operator, with the user's login on each code host.

use crate::token::Claims;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// One trusted authorization server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IssuerConfig {
    /// The issuer identifier, compared exactly with `iss`.
    pub issuer: String,
    /// A local key set; without it, keys are discovered from the issuer's metadata.
    #[serde(default)]
    pub jwks_file: Option<PathBuf>,
    /// Code-host login by claim: `{"github.com" = "github_login"}`.
    #[serde(default)]
    pub login_claims: BTreeMap<String, String>,
    /// The subject is the user's login on this host (an authorization server that federates the host).
    #[serde(default)]
    pub subject_is_login_on: Option<String>,
    /// Scopes every token must carry.
    #[serde(default = "default_scopes")]
    pub required_scopes: Vec<String>,
    /// Subjects that are operators: administration and metadata, content only through break-glass.
    #[serde(default)]
    pub operators: Vec<String>,
}

fn default_scopes() -> Vec<String> {
    vec!["cerag.read".into()]
}

/// A service client with explicit repository grants (client-credentials tokens).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServiceConfig {
    /// Its client ID.
    pub client_id: String,
    /// Catalogue names it may read.
    pub repos: Vec<String>,
}

/// Request limits (SEC-052).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Calls per identity per minute.
    #[serde(default = "per_identity")]
    pub per_identity_per_minute: u32,
    /// Calls per tenant per minute.
    #[serde(default = "per_tenant")]
    pub per_tenant_per_minute: u32,
    /// Denied repository probes per identity per minute before a scraping alert (SEC-073).
    #[serde(default = "probes")]
    pub denied_probes_per_minute: u32,
}

fn per_identity() -> u32 {
    600
}
fn per_tenant() -> u32 {
    6_000
}
fn probes() -> u32 {
    20
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            per_identity_per_minute: per_identity(),
            per_tenant_per_minute: per_tenant(),
            denied_probes_per_minute: probes(),
        }
    }
}

/// The resource server's configuration (`[auth]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthConfig {
    /// This resource's canonical URL (`https://cerag.example.com/mcp`), the audience tokens must name.
    pub resource: String,
    /// Further accepted audiences.
    #[serde(default)]
    pub audiences: Vec<String>,
    /// Trusted authorization servers.
    #[serde(default, rename = "issuer")]
    pub issuers: Vec<IssuerConfig>,
    /// Service clients.
    #[serde(default, rename = "service")]
    pub services: Vec<ServiceConfig>,
    /// Client IDs allowed; empty allows any client the authorization server issued for.
    #[serde(default)]
    pub allowed_clients: Vec<String>,
    /// Clients must be identified by Client ID Metadata Documents: `client_id` is an `https` URL.
    #[serde(default = "yes")]
    pub client_metadata_documents: bool,
    /// Clock skew tolerated for token times.
    #[serde(default = "leeway")]
    pub leeway_secs: u64,
    /// How long a user's readable set is reused when nothing changed.
    #[serde(default = "cache_secs")]
    pub cache_secs: u64,
    /// Repositories checked live with the host on each call, failing closed (SEC-024).
    #[serde(default)]
    pub sensitive: Vec<String>,
    /// How long a live check is trusted.
    #[serde(default = "live_secs")]
    pub live_check_secs: u64,
    /// Limits.
    #[serde(default)]
    pub limits: Limits,
}

fn yes() -> bool {
    true
}
fn leeway() -> u64 {
    60
}
fn cache_secs() -> u64 {
    30
}
fn live_secs() -> u64 {
    60
}

impl AuthConfig {
    /// A configuration for `resource` trusting `issuers`, with defaults.
    pub fn new(resource: &str, issuers: Vec<IssuerConfig>) -> Self {
        Self {
            resource: resource.into(),
            audiences: Vec::new(),
            issuers,
            services: Vec::new(),
            allowed_clients: Vec::new(),
            client_metadata_documents: true,
            leeway_secs: leeway(),
            cache_secs: cache_secs(),
            sensitive: Vec::new(),
            live_check_secs: live_secs(),
            limits: Limits::default(),
        }
    }

    /// Every accepted audience.
    pub fn all_audiences(&self) -> Vec<String> {
        let mut v = vec![self.resource.clone()];
        v.extend(self.audiences.iter().cloned());
        v
    }
}

impl IssuerConfig {
    /// An issuer with defaults.
    pub fn new(issuer: &str) -> Self {
        Self {
            issuer: issuer.into(),
            jwks_file: None,
            login_claims: BTreeMap::new(),
            subject_is_login_on: None,
            required_scopes: default_scopes(),
            operators: Vec::new(),
        }
    }
}

/// What kind of principal a token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A person, reading what the code host lets them read.
    User,
    /// A service client, reading its configured repositories.
    Service,
    /// An operator: no repository content without a break-glass grant (SEC-027).
    Operator,
}

/// An authenticated principal (SEC-020). Holds no token: nothing downstream can forward one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    /// Issuer.
    pub issuer: String,
    /// Subject.
    pub subject: String,
    /// The OAuth client acting for it.
    pub client_id: Option<String>,
    /// Kind.
    pub kind: Kind,
    /// Login per code host.
    pub logins: BTreeMap<String, String>,
    /// For services: the repositories granted.
    pub service_repos: Vec<String>,
    /// Scopes granted.
    pub scopes: Vec<String>,
}

impl Identity {
    /// A stable key: issuer and subject.
    pub fn key(&self) -> String {
        format!("{}#{}", self.issuer, self.subject)
    }

    /// How audit records name it.
    pub fn actor(&self) -> String {
        let kind = match self.kind {
            Kind::User => "user",
            Kind::Service => "service",
            Kind::Operator => "operator",
        };
        format!("{kind}:{}", self.key())
    }
}

/// Why a valid token maps to no identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapError {
    /// A required scope is missing (`insufficient_scope`).
    Scope(String),
    /// The client is not allowed, or is not identified by a metadata document.
    Client(String),
    /// No configured issuer.
    Issuer,
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MapError::Scope(s) => write!(f, "the token lacks scope `{s}`"),
            MapError::Client(c) => write!(f, "{c}"),
            MapError::Issuer => write!(f, "the issuer is not trusted by this server"),
        }
    }
}

/// Whether `id` is a Client ID Metadata Document URL: `https` with a path.
pub fn is_metadata_document(id: &str) -> bool {
    id.strip_prefix("https://")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(host, path)| !host.is_empty() && !path.is_empty() && !id.contains('#'))
}

/// Maps validated claims to an identity.
pub fn map(config: &AuthConfig, claims: &Claims) -> Result<Identity, MapError> {
    let issuer = config
        .issuers
        .iter()
        .find(|i| i.issuer == claims.issuer)
        .ok_or(MapError::Issuer)?;
    for s in &issuer.required_scopes {
        if !claims.scopes.iter().any(|x| x == s) {
            return Err(MapError::Scope(s.clone()));
        }
    }
    if config.client_metadata_documents {
        match &claims.client_id {
            Some(c) if is_metadata_document(c) => {}
            Some(c) => {
                return Err(MapError::Client(format!(
                    "client `{c}` is not identified by a Client ID Metadata Document"
                )));
            }
            None => return Err(MapError::Client("the token names no client".into())),
        }
    }
    if !config.allowed_clients.is_empty()
        && !claims
            .client_id
            .as_ref()
            .is_some_and(|c| config.allowed_clients.contains(c))
    {
        return Err(MapError::Client("this client is not allowed".into()));
    }
    let service = config
        .services
        .iter()
        .find(|s| claims.client_id.as_deref() == Some(s.client_id.as_str()) && claims.subject == s.client_id);
    let mut logins = BTreeMap::new();
    for (host, claim) in &issuer.login_claims {
        if let Some(l) = claims
            .raw
            .get(claim)
            .and_then(|v| v.as_str())
            .filter(|l| !l.is_empty())
        {
            logins.insert(host.clone(), l.to_string());
        }
    }
    if let Some(host) = &issuer.subject_is_login_on {
        logins.insert(host.clone(), claims.subject.clone());
    }
    let kind = if service.is_some() {
        Kind::Service
    } else if issuer.operators.contains(&claims.subject) {
        Kind::Operator
    } else {
        Kind::User
    };
    Ok(Identity {
        issuer: claims.issuer.clone(),
        subject: claims.subject.clone(),
        client_id: claims.client_id.clone(),
        kind,
        logins: if kind == Kind::User {
            logins
        } else {
            BTreeMap::new()
        },
        service_repos: service.map(|s| s.repos.clone()).unwrap_or_default(),
        scopes: claims.scopes.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn claims(sub: &str, client: Option<&str>, scope: &str, extra: serde_json::Value) -> Claims {
        let mut raw = serde_json::Map::new();
        if let serde_json::Value::Object(m) = extra {
            raw.extend(m);
        }
        Claims {
            issuer: "https://idp.test".into(),
            subject: sub.into(),
            client_id: client.map(String::from),
            scopes: scope.split_whitespace().map(String::from).collect(),
            expires_at: 0,
            raw,
        }
    }

    fn config() -> AuthConfig {
        let mut i = IssuerConfig::new("https://idp.test");
        i.login_claims.insert("github.com".into(), "github_login".into());
        i.operators.push("ops-1".into());
        let mut c = AuthConfig::new("https://cerag.test/mcp", vec![i]);
        c.services.push(ServiceConfig {
            client_id: "https://ci.test/client.json".into(),
            repos: vec!["github.com/acme/shop".into()],
        });
        c
    }

    #[test]
    fn users_services_and_operators() {
        let c = config();
        let app = Some("https://app.test/client.json");
        let u = map(
            &c,
            &claims("u1", app, "cerag.read", json!({"github_login": "octo"})),
        )
        .unwrap();
        assert_eq!(u.kind, Kind::User);
        assert_eq!(u.logins["github.com"], "octo");
        assert_eq!(u.actor(), "user:https://idp.test#u1");
        let ci = "https://ci.test/client.json";
        let s = map(&c, &claims(ci, Some(ci), "cerag.read", json!({}))).unwrap();
        assert_eq!(s.kind, Kind::Service);
        assert_eq!(s.service_repos, ["github.com/acme/shop"]);
        let o = map(
            &c,
            &claims("ops-1", app, "cerag.read", json!({"github_login": "root"})),
        )
        .unwrap();
        assert_eq!(o.kind, Kind::Operator);
        assert!(o.logins.is_empty(), "operators read nothing through host logins");
    }

    #[test]
    fn scopes_and_clients_are_checked() {
        let mut c = config();
        let app = Some("https://app.test/client.json");
        assert_eq!(
            map(&c, &claims("u1", app, "openid", json!({}))),
            Err(MapError::Scope("cerag.read".into()))
        );
        assert!(matches!(
            map(&c, &claims("u1", Some("my-app"), "cerag.read", json!({}))),
            Err(MapError::Client(_))
        ));
        assert!(matches!(
            map(&c, &claims("u1", None, "cerag.read", json!({}))),
            Err(MapError::Client(_))
        ));
        c.allowed_clients = vec!["https://other.test/c.json".into()];
        assert!(matches!(
            map(&c, &claims("u1", app, "cerag.read", json!({}))),
            Err(MapError::Client(_))
        ));
        assert!(is_metadata_document("https://app.test/client.json"));
        assert!(!is_metadata_document("http://app.test/client.json"));
        assert!(!is_metadata_document("https://app.test"));
    }
}
