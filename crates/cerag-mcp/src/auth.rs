//! MCP over HTTP as an OAuth 2.1 resource server (BP-24: TOOL-044, SEC-020, SEC-022, SEC-052,
//! SEC-070 to SEC-073, SEC-084).
//!
//! Every request to `/mcp` needs a bearer token in the `Authorization` header; there is no anonymous
//! access. The token is validated (issuer, audience, signature, lifetime), mapped to an identity, and
//! then **removed from the request**: nothing past this layer sees it, so it cannot be forwarded. The
//! identity's read scope is computed from mirrored permissions and travels with the request; the tool
//! layer serves only repositories in it.
//!
//! Failures follow RFC 6750 and RFC 9728: `401` with `WWW-Authenticate: Bearer resource_metadata=…`
//! pointing at `/.well-known/oauth-protected-resource/mcp`, which names the trusted authorization
//! servers; `403 insufficient_scope`; `429` with `Retry-After` past the per-identity or per-tenant
//! limit. Each tool call, refusal, and break-glass use is written to the audit log with metadata only.

use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode, header};
use axum::response::Response;
use cerag_authz::access::{Decision, Resolver};
use cerag_authz::audit::{self, AuditLog};
use cerag_authz::identity::{self, AuthConfig, Identity, MapError};
use cerag_authz::limit::{Buckets, Window};
use cerag_authz::token::{self, Validator};
use cerag_authz::{AuditEvent, ReadScope};
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The scope tokens must carry, advertised in the resource metadata.
pub const SCOPE: &str = "cerag.read";

/// Who is calling, attached to each authenticated request.
#[derive(Debug, Clone)]
pub struct Caller {
    /// The identity.
    pub identity: Identity,
    /// Its read scope, and the break-glass grant behind it if any.
    pub decision: Decision,
    /// The run the call belongs to (`X-Cerag-Run-Id`, or one per request).
    pub run_id: String,
    /// The repository the connection selected (`?repo=` or `X-Cerag-Repo`).
    pub repo: Option<String>,
}

/// The resource server: validators, identity mapping, scopes, limits and the audit log.
pub struct HttpAuth {
    config: AuthConfig,
    validators: Vec<Validator>,
    resolver: Arc<Resolver>,
    audit: Arc<dyn AuditLog>,
    tenant: String,
    buckets: Buckets,
    probes: Window,
    seq: AtomicU64,
    now: fn() -> u64,
}

impl std::fmt::Debug for HttpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpAuth")
            .field("resource", &self.config.resource)
            .field(
                "issuers",
                &self.validators.iter().map(|v| &v.issuer).collect::<Vec<_>>(),
            )
            .finish()
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Why a request was refused.
#[derive(Debug)]
pub struct Refusal {
    status: StatusCode,
    error: Option<&'static str>,
    description: String,
    retry_after: Option<u64>,
}

impl HttpAuth {
    /// A resource server. `validators` holds one per configured issuer.
    pub fn new(
        config: AuthConfig,
        validators: Vec<Validator>,
        resolver: Arc<Resolver>,
        audit: Arc<dyn AuditLog>,
        tenant: &str,
    ) -> Self {
        Self {
            config,
            validators,
            resolver,
            audit,
            tenant: tenant.into(),
            buckets: Buckets::default(),
            probes: Window::default(),
            seq: AtomicU64::new(0),
            now: unix_now,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// The audit log.
    pub fn audit(&self) -> &Arc<dyn AuditLog> {
        &self.audit
    }

    /// The protected-resource metadata URL for the resource (RFC 9728 §3.1).
    pub fn metadata_url(&self) -> String {
        let r = &self.config.resource;
        let (scheme, rest) = r.split_once("://").unwrap_or(("https", r));
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            format!("{scheme}://{host}/.well-known/oauth-protected-resource")
        } else {
            format!("{scheme}://{host}/.well-known/oauth-protected-resource/{path}")
        }
    }

    /// The protected-resource metadata document.
    pub fn metadata(&self) -> Value {
        json!({
            "resource": self.config.resource,
            "authorization_servers": self.config.issuers.iter().map(|i| i.issuer.clone()).collect::<Vec<_>>(),
            "bearer_methods_supported": ["header"],
            "scopes_supported": [SCOPE],
            "resource_name": "CERAG",
        })
    }

    fn run_id(&self, given: Option<&str>) -> String {
        if let Some(g) =
            given.filter(|g| !g.is_empty() && g.len() <= 128 && g.bytes().all(|b| b.is_ascii_graphic()))
        {
            return g.to_string();
        }
        let n = self.seq.fetch_add(1, Ordering::Relaxed);
        let h = blake3::hash(format!("{}:{}:{n}", audit::now_ms(), std::process::id()).as_bytes());
        format!("run-{}", &h.to_hex()[..16])
    }

    fn deny(&self, actor: &str, reason: &str, run_id: &str) {
        audit::record(
            self.audit.as_ref(),
            AuditEvent {
                actor: actor.into(),
                run_id: Some(run_id.into()),
                action: "auth.denied".into(),
                outcome: "denied".into(),
                detail: json!({ "reason": reason }),
                ..Default::default()
            },
        );
    }

    /// Authenticates a request: validates its bearer token, maps the identity, applies limits and
    /// computes its scope. On success the `Authorization` header is gone from `req` and a [`Caller`]
    /// is in its extensions. Blocking: key fetches and permission reads may wait on the network.
    pub fn authenticate(&self, req: &mut Request<Body>) -> Result<Caller, Refusal> {
        let run_id = self.run_id(req.headers().get("x-cerag-run-id").and_then(|v| v.to_str().ok()));
        let query = req.uri().query().unwrap_or("").to_string();
        let mut repo = req
            .headers()
            .get("x-cerag-repo")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        for kv in query.split('&') {
            match kv.split_once('=') {
                Some(("access_token", _)) => {
                    self.deny("anonymous", "token in the query string", &run_id);
                    return Err(refusal(
                        StatusCode::BAD_REQUEST,
                        Some("invalid_request"),
                        "send the token in the Authorization header, never in the URL",
                    ));
                }
                Some(("repo", v)) if repo.is_none() => repo = Some(percent_decode(v)),
                _ => {}
            }
        }
        // Take the header out first: whatever happens next, it is not passed on.
        let auth = req.headers_mut().remove(header::AUTHORIZATION);
        let Some(auth) = auth else {
            self.deny("anonymous", "no bearer token", &run_id);
            return Err(refusal(
                StatusCode::UNAUTHORIZED,
                None,
                "a bearer token is required",
            ));
        };
        let token = auth
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer ").or_else(|| v.strip_prefix("bearer ")))
            .map(str::trim)
            .filter(|t| !t.is_empty());
        let Some(token) = token else {
            self.deny("anonymous", "malformed Authorization header", &run_id);
            return Err(refusal(
                StatusCode::UNAUTHORIZED,
                Some("invalid_request"),
                "use the Bearer scheme",
            ));
        };
        let validator =
            token::peek_issuer(token).and_then(|iss| self.validators.iter().find(|v| v.issuer == iss));
        let Some(validator) = validator else {
            self.deny("anonymous", "untrusted issuer", &run_id);
            return Err(refusal(
                StatusCode::UNAUTHORIZED,
                Some("invalid_token"),
                &token::TokenError::Issuer.to_string(),
            ));
        };
        let claims = validator.validate(token, (self.now)()).map_err(|e| {
            self.deny("anonymous", &e.to_string(), &run_id);
            refusal(StatusCode::UNAUTHORIZED, Some("invalid_token"), &e.to_string())
        })?;
        let id = identity::map(&self.config, &claims).map_err(|e| {
            let actor = format!("user:{}#{}", claims.issuer, claims.subject);
            self.deny(&actor, &e.to_string(), &run_id);
            match e {
                MapError::Scope(_) => {
                    refusal(StatusCode::FORBIDDEN, Some("insufficient_scope"), &e.to_string())
                }
                _ => refusal(StatusCode::UNAUTHORIZED, Some("invalid_token"), &e.to_string()),
            }
        })?;
        let limits = self.config.limits;
        for (key, per_minute) in [
            (format!("id:{}", id.key()), limits.per_identity_per_minute),
            (format!("tenant:{}", self.tenant), limits.per_tenant_per_minute),
        ] {
            if let Err(wait) = self.buckets.take(&key, per_minute) {
                let secs = wait.as_secs().max(1);
                if self.probes.hit(&format!("limited:{key}"), 1) {
                    tracing::warn!(target: "cerag::alerts", kind = "rate_limit", key = %key,
                        "request limit reached");
                }
                self.deny(&id.actor(), "request limit", &run_id);
                return Err(Refusal {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    error: None,
                    description: "request limit reached".into(),
                    retry_after: Some(secs),
                });
            }
        }
        let decision = self.resolver.decide(&id);
        if let Some(g) = &decision.break_glass {
            cerag_telemetry::recorder::count("authz.break_glass", &[], 1);
            tracing::warn!(target: "cerag::alerts", kind = "break_glass", operator = %id.key(), grant = %g,
                "operator access to repository content");
        }
        let caller = Caller {
            identity: id,
            decision,
            run_id,
            repo,
        };
        req.extensions_mut().insert(caller.clone());
        Ok(caller)
    }

    /// The call context a caller's tool call runs with.
    pub fn context(caller: &Caller) -> cerag_tools::CallContext {
        cerag_tools::CallContext {
            scope: caller.decision.scope.clone(),
            paths: caller.decision.paths.clone(),
            repo: caller.repo.clone(),
            ..Default::default()
        }
    }

    /// Audits one tool call (metadata only: the tool, argument names, the repository served, the
    /// outcome and result count), and raises a scraping alert when an identity keeps naming
    /// repositories it cannot read (SEC-073).
    pub fn audit_call(&self, caller: &Caller, tool: &str, args: &Value, response: &cerag_api::Response) {
        let s = &response.structured;
        let repo = s["scope"]["repo"].as_str().map(String::from);
        let probe = response.is_error && s["parameter"].as_str() == Some("repo");
        let outcome = if !response.is_error {
            "ok"
        } else if probe || s["code"].as_str() == Some("unavailable") && caller.decision.scope.is_empty() {
            "denied"
        } else {
            "error"
        };
        let mut arg_names: Vec<&str> = args
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect())
            .unwrap_or_default();
        arg_names.sort();
        let mut detail = json!({
            "tool": tool,
            "args": arg_names,
            "results": s["results"].as_array().map_or(0, |r| r.len()),
            "code": s["code"],
        });
        if let Some(g) = &caller.decision.break_glass {
            detail["break_glass"] = json!(g);
        }
        let action = if caller.decision.break_glass.is_some() {
            "breakglass.use"
        } else {
            "tool.call"
        };
        audit::record(
            self.audit.as_ref(),
            AuditEvent {
                actor: caller.identity.actor(),
                client: caller.identity.client_id.clone(),
                run_id: Some(caller.run_id.clone()),
                action: action.into(),
                target: repo.or_else(|| caller.repo.clone()),
                outcome: outcome.into(),
                detail,
            },
        );
        if probe
            && self.probes.hit(
                &format!("probe:{}", caller.identity.key()),
                self.config.limits.denied_probes_per_minute,
            )
        {
            tracing::warn!(target: "cerag::alerts", kind = "permission_probe", identity = %caller.identity.key(),
                "an identity keeps naming repositories it cannot read");
        }
    }
}

fn refusal(status: StatusCode, error: Option<&'static str>, description: &str) -> Refusal {
    Refusal {
        status,
        error,
        description: description.to_string(),
        retry_after: None,
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

impl Refusal {
    /// The HTTP response, with `WWW-Authenticate` naming the resource metadata.
    pub fn response(&self, metadata_url: &str) -> Response {
        let mut challenge = format!("Bearer resource_metadata=\"{metadata_url}\", scope=\"{SCOPE}\"");
        if let Some(e) = self.error {
            let desc = self.description.replace(['"', '\\'], "'");
            challenge.push_str(&format!(", error=\"{e}\", error_description=\"{desc}\""));
        }
        let body =
            json!({ "error": self.error.unwrap_or("unauthorized"), "error_description": self.description });
        let mut r = Response::new(Body::from(body.to_string()));
        *r.status_mut() = self.status;
        // Security events for the dashboards (BP-27): refusals by status, and quota refusals.
        match self.status {
            StatusCode::TOO_MANY_REQUESTS => {
                cerag_telemetry::recorder::count("quota.refused", &[("quota", "requests")], 1)
            }
            s => cerag_telemetry::recorder::count(
                "authz.denied",
                &[("where", "http"), ("status", s.as_str())],
                1,
            ),
        }
        let h = r.headers_mut();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if matches!(self.status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN)
            && let Ok(v) = HeaderValue::from_str(&challenge)
        {
            h.insert(header::WWW_AUTHENTICATE, v);
        }
        if let Some(s) = self.retry_after
            && let Ok(v) = HeaderValue::from_str(&s.to_string())
        {
            h.insert(header::RETRY_AFTER, v);
        }
        r
    }

    /// The status.
    pub fn status(&self) -> StatusCode {
        self.status
    }
}

/// The axum middleware: authenticates, then passes the request on without its token.
pub async fn middleware(
    axum::extract::State(auth): axum::extract::State<Arc<HttpAuth>>,
    req: Request<Body>,
    next: axum::middleware::Next,
) -> Response {
    let a = auth.clone();
    let checked = tokio::task::spawn_blocking(move || {
        let mut req = req;
        let r = a.authenticate(&mut req);
        (req, r)
    })
    .await;
    match checked {
        Ok((req, Ok(_))) => next.run(req).await,
        Ok((_, Err(refusal))) => refusal.response(&auth.metadata_url()),
        Err(e) => refusal(
            StatusCode::INTERNAL_SERVER_ERROR,
            None,
            &format!("authentication failed: {e}"),
        )
        .response(&auth.metadata_url()),
    }
}

/// A scope with nothing in it, for requests that reach a tool without a caller (never, when the
/// middleware is installed; this keeps a misconfiguration closed).
pub fn closed() -> cerag_tools::CallContext {
    cerag_tools::CallContext {
        scope: ReadScope::none(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cerag_authz::acl::{MemoryStore, RepoAccess, Visibility};
    use cerag_authz::audit::MemoryAudit;
    use cerag_authz::token::testing::Signer;
    use cerag_authz::token::{Jwks, KeySource, Keys};
    use cerag_authz::{AuthzStore, IssuerConfig};

    const ISS: &str = "https://idp.test";
    const RES: &str = "https://cerag.test/mcp";

    fn setup() -> (Signer, HttpAuth, Arc<MemoryAudit>) {
        let s = Signer::new("k");
        let mut i = IssuerConfig::new(ISS);
        i.login_claims.insert("github.com".into(), "gh".into());
        let mut cfg = AuthConfig::new(RES, vec![i]);
        cfg.limits.per_identity_per_minute = 3;
        let v = Validator {
            issuer: ISS.into(),
            audiences: cfg.all_audiences(),
            keys: Keys::new(KeySource::Static(Jwks { keys: vec![s.jwk()] })),
            leeway: 0,
        };
        let store = Arc::new(MemoryStore::default());
        store
            .put_access(&RepoAccess {
                repo: "github.com/acme/a".into(),
                host: "github.com".into(),
                owner: "acme".into(),
                visibility: Visibility::Private,
                readers: ["octo".to_string()].into(),
                synced_at: 0,
            })
            .unwrap();
        let resolver = Arc::new(Resolver::new(store, std::time::Duration::from_secs(30)));
        let audit = Arc::new(MemoryAudit::new("t"));
        (
            s,
            HttpAuth::new(cfg, vec![v], resolver, audit.clone(), "t"),
            audit,
        )
    }

    fn token(s: &Signer, sub: &str, scope: &str) -> String {
        let now = unix_now();
        s.sign(
            &json!({"iss": ISS, "aud": RES, "sub": sub, "exp": now + 60, "scope": scope,
            "client_id": "https://app.test/client.json", "gh": sub}),
        )
    }

    fn request(auth: Option<&str>, uri: &str) -> Request<Body> {
        let mut b = Request::builder().uri(uri).method("POST");
        if let Some(a) = auth {
            b = b.header(header::AUTHORIZATION, a);
        }
        b.body(Body::empty()).unwrap()
    }

    #[test]
    fn a_valid_token_yields_a_scoped_caller_and_leaves_no_token_behind() {
        let (s, a, audit) = setup();
        let mut req = request(
            Some(&format!("Bearer {}", token(&s, "octo", "cerag.read"))),
            "/mcp?repo=github.com%2Facme%2Fa",
        );
        let c = a.authenticate(&mut req).unwrap();
        assert!(
            req.headers().get(header::AUTHORIZATION).is_none(),
            "the token is not passed on"
        );
        assert!(req.extensions().get::<Caller>().is_some());
        assert!(c.decision.scope.allows("github.com/acme/a"));
        assert_eq!(c.repo.as_deref(), Some("github.com/acme/a"));
        assert!(c.run_id.starts_with("run-"));
        let mut other = request(
            Some(&format!("Bearer {}", token(&s, "stranger", "cerag.read"))),
            "/mcp",
        );
        assert!(a.authenticate(&mut other).unwrap().decision.scope.is_empty());
        assert!(
            audit.all().is_empty(),
            "successful authentication is audited per call, not here"
        );
    }

    #[test]
    fn refusals_carry_the_right_status_and_challenge() {
        let (s, a, audit) = setup();
        let no = a.authenticate(&mut request(None, "/mcp")).unwrap_err();
        assert_eq!(no.status(), StatusCode::UNAUTHORIZED);
        let r = no.response(&a.metadata_url());
        let challenge = r.headers()[header::WWW_AUTHENTICATE].to_str().unwrap();
        assert!(
            challenge.contains(
                "resource_metadata=\"https://cerag.test/.well-known/oauth-protected-resource/mcp\""
            ),
            "{challenge}"
        );
        assert!(
            !challenge.contains("error="),
            "no error code when no token was sent"
        );
        let bad = a
            .authenticate(&mut request(Some("Bearer not.a.jwt"), "/mcp"))
            .unwrap_err();
        assert_eq!(bad.status(), StatusCode::UNAUTHORIZED);
        assert!(
            bad.response("m").headers()[header::WWW_AUTHENTICATE]
                .to_str()
                .unwrap()
                .contains("invalid_token")
        );
        let scope = a
            .authenticate(&mut request(
                Some(&format!("Bearer {}", token(&s, "octo", "openid"))),
                "/mcp",
            ))
            .unwrap_err();
        assert_eq!(scope.status(), StatusCode::FORBIDDEN);
        let query = a
            .authenticate(&mut request(None, "/mcp?access_token=abc"))
            .unwrap_err();
        assert_eq!(query.status(), StatusCode::BAD_REQUEST);
        let basic = a
            .authenticate(&mut request(Some("Basic dTpw"), "/mcp"))
            .unwrap_err();
        assert_eq!(basic.status(), StatusCode::UNAUTHORIZED);
        // Limits: three a minute for one identity.
        let t = token(&s, "octo", "cerag.read");
        for _ in 0..3 {
            a.authenticate(&mut request(Some(&format!("Bearer {t}")), "/mcp"))
                .unwrap();
        }
        let limited = a
            .authenticate(&mut request(Some(&format!("Bearer {t}")), "/mcp"))
            .unwrap_err();
        assert_eq!(limited.status(), StatusCode::TOO_MANY_REQUESTS);
        assert!(limited.response("m").headers().contains_key(header::RETRY_AFTER));
        let denials = audit.all();
        assert!(
            denials
                .iter()
                .all(|r| r.event.action == "auth.denied" && r.event.outcome == "denied")
        );
        assert_eq!(denials.len(), 6);
        assert!(
            !serde_json::to_string(&denials).unwrap().contains(&t),
            "tokens never reach the audit log"
        );
        assert_eq!(a.metadata()["authorization_servers"], json!([ISS]));
    }

    #[test]
    fn decoding() {
        assert_eq!(percent_decode("github.com%2Facme%2Fa"), "github.com/acme/a");
        assert_eq!(percent_decode("a%2"), "a%2");
        assert_eq!(percent_decode("%zz"), "%zz");
    }
}
