//! Assembling the OAuth resource server from a server configuration (BP-24): token validators per
//! issuer, the permission resolver with live checks for sensitive repositories, and the audit log.
//! The HTTP layer itself is in `cerag-mcp`.

use crate::config::ServerConfig;
use cerag_authz::access::{LiveCheck, Resolver};
use cerag_authz::token::{self, Fetch, Jwks, KeySource, Keys, Validator};
use cerag_authz::{AuthConfig, AuthzStore};
use cerag_connectors::{Connector, RepoName};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// Fetches URLs over verified TLS (issuer metadata and key sets).
pub fn fetcher(extra_ca: Option<&std::path::Path>) -> Result<Fetch, String> {
    let http = cerag_connectors::http::Client::new(extra_ca).map_err(|e| e.to_string())?;
    Ok(Arc::new(move |url: &str| {
        if !url.starts_with("https://") && !is_local(url) {
            return Err(format!("refusing to fetch {url} without TLS"));
        }
        let r = http.get(url, &[]).map_err(|e| e.to_string())?;
        Ok(r.body)
    }))
}

fn is_local(url: &str) -> bool {
    let rest = url.strip_prefix("http://").unwrap_or("");
    let host = rest.split(['/', ':']).next().unwrap_or("");
    crate::tls::is_loopback(host)
}

/// One validator per configured issuer: keys from `jwks_file`, else discovered from the issuer's own
/// metadata (which must name the same issuer).
pub fn validators(cfg: &AuthConfig, fetch: &Fetch) -> Result<Vec<Validator>, String> {
    cfg.issuers
        .iter()
        .map(|i| {
            let source = match &i.jwks_file {
                Some(p) => {
                    let text = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
                    let jwks: Jwks =
                        serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", p.display()))?;
                    KeySource::Static(jwks)
                }
                None => KeySource::Remote {
                    jwks_uri: token::discover(&i.issuer, fetch)
                        .map_err(|e| format!("issuer {}: {e}", i.issuer))?,
                    fetch: fetch.clone(),
                },
            };
            Ok(Validator {
                issuer: i.issuer.clone(),
                audiences: cfg.all_audiences(),
                keys: Keys::new(source),
                leeway: cfg.leeway_secs,
            })
        })
        .collect()
}

/// Live permission checks through the connectors (SEC-024).
pub struct HostCheck {
    connectors: BTreeMap<String, Arc<dyn Connector>>,
}

impl std::fmt::Debug for HostCheck {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostCheck")
            .field("hosts", &self.connectors.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl HostCheck {
    /// Checks against these connectors.
    pub fn new(connectors: Vec<Arc<dyn Connector>>) -> Self {
        Self {
            connectors: connectors
                .into_iter()
                .map(|c| (c.host().to_string(), c))
                .collect(),
        }
    }
}

impl LiveCheck for HostCheck {
    fn can_read(&self, repo: &str, logins: &BTreeMap<String, String>) -> Result<bool, String> {
        let name = RepoName::parse(repo).ok_or_else(|| format!("{repo} is not a host repository"))?;
        let Some(c) = self.connectors.get(&name.host) else {
            return Err(format!("no connector for {}", name.host));
        };
        match logins.get(&name.host) {
            // Without a login on the host only public repositories are readable; ask the host.
            None => c
                .access(&name)
                .map(|a| a.visibility == cerag_connectors::ReadVisibility::Public),
            Some(login) => c.can_read(&name, login),
        }
        .map_err(|e| e.to_string())
    }
}

/// The permission resolver for a configuration: mirrored permissions from `store`, and live checks
/// through the configured connectors for the repositories marked sensitive.
pub fn resolver(cfg: &ServerConfig, store: Arc<dyn AuthzStore>) -> Result<Resolver, String> {
    let auth = cfg
        .auth
        .as_ref()
        .ok_or("the configuration has no [auth] section")?;
    let r = Resolver::new(store, Duration::from_secs(auth.cache_secs));
    if auth.sensitive.is_empty() {
        return Ok(r);
    }
    let connectors = cfg
        .connectors
        .iter()
        .map(|c| c.build())
        .collect::<Result<Vec<_>, _>>()?;
    Ok(r.with_live_check(
        auth.sensitive.iter().cloned(),
        Arc::new(HostCheck::new(connectors)),
        Duration::from_secs(auth.live_check_secs),
    ))
}
