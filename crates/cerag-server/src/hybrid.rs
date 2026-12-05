//! Proof-gated access to a trusted, path-obfuscated index snapshot.

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router, routing::post};
use cerag_authz::{AuditEvent, AuditLog, ReadScope};
use cerag_cas::{LocalStore, SegmentKey, SegmentStore};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Files accepted in a single redemption.
pub const MAX_PROOFS: usize = 16;
/// Indexed blob size limit for this transport.
pub const MAX_BLOB: usize = 2 * 1024 * 1024;
/// Maximum total sealed segment size for one file.
pub const MAX_SEGMENTS: usize = 1024 * 1024;
const TTL: Duration = Duration::from_secs(60);
const MAX_PENDING: usize = 4096;
const MAX_TAG_BYTES: usize = 4096;

fn path_tag(key: &[u8; 32], path: &str) -> Option<String> {
    let mut prefix = blake3::Hasher::new_keyed(key);
    let mut tokens = Vec::new();
    for component in path.split('/') {
        if component.is_empty()
            || matches!(component, "." | "..")
            || component.eq_ignore_ascii_case(".git")
            || component.chars().any(|c| c.is_control() || c == '\\')
        {
            return None;
        }
        prefix.update(&(component.len() as u64).to_le_bytes());
        prefix.update(component.as_bytes());
        tokens.push(prefix.finalize().to_hex().to_string());
    }
    let tag = tokens.join("/");
    (tag.len() <= MAX_TAG_BYTES).then_some(tag)
}

/// Tokenizes the path on the client. Parent tags agree for paths in the same directory.
pub fn tag_path(secret: &[u8; 32], repo: &str, path: &str) -> Option<String> {
    let key = blake3::derive_key("cerag hybrid paths v1", secret);
    let repo_key = blake3::keyed_hash(&key, repo.as_bytes());
    path_tag(repo_key.as_bytes(), path)
}

fn valid_tag(tag: &str) -> bool {
    tag.len() <= MAX_TAG_BYTES && tag.split('/').all(|p| SegmentKey::from_hex(p).is_some())
}

/// A challenge response using the full blob and a key derived from this nonce and path token.
pub fn prove(nonce: &[u8; 32], tag: &str, blob: &[u8]) -> [u8; 32] {
    let root = blake3::derive_key("cerag hybrid possession v1", nonce);
    let key = blake3::keyed_hash(&root, tag.as_bytes());
    *blake3::keyed_hash(key.as_bytes(), blob).as_bytes()
}

/// Repository and immutable generation named by a pull request.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    /// Catalogue repository name used for authorization.
    pub repo: String,
    /// Snapshot generation.
    pub generation: String,
}

/// One file in the publisher's obfuscated manifest.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    /// Digest of the indexed bytes, addressing an object in the snapshot blob directory.
    pub blob: SegmentKey,
    /// Reusable per-file CAS segment keys.
    pub segments: Vec<SegmentKey>,
}

/// Immutable metadata produced by a trusted publisher.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Transport version.
    pub version: u32,
    /// Tenant catalogue namespace.
    pub tenant: String,
    /// Repository and generation.
    pub scope: Scope,
    /// Path-tagged files. No plaintext paths or cross-file segments.
    pub files: BTreeMap<String, File>,
}

/// Challenge issued to an authenticated reader for one batch.
#[derive(Serialize, Deserialize)]
pub struct Challenge {
    /// CSPRNG nonce, valid once.
    pub nonce: [u8; 32],
}

/// One proof, per requested file.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Proof {
    /// Opaque path tag.
    pub tag: String,
    /// Keyed digest over the local file.
    pub value: [u8; 32],
}

/// Redeems a challenge for a subset of proven and readable files.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pull {
    /// The original scope.
    pub scope: Scope,
    /// The issued nonce.
    pub nonce: [u8; 32],
    /// Claimed files.
    pub proofs: Vec<Proof>,
}

/// Verified objects for one requested file.
#[derive(Serialize, Deserialize)]
pub struct Derived {
    /// The requested opaque path tag.
    pub tag: String,
    /// CAS keys and sealed objects, only after proof and authorization.
    pub objects: Vec<(SegmentKey, Vec<u8>)>,
}

/// An authenticated principal and a fresh repository scope.
pub struct Principal {
    /// Stable identity key from the authentication layer.
    pub user: String,
    /// Tenant from server configuration, never from the request.
    pub tenant: String,
    /// Mirrored and live permissions from the authentication layer.
    pub access: ReadScope,
}

struct Pending {
    user: String,
    expires: Instant,
}

/// A service instance for one immutable tenant/repository/generation snapshot.
pub struct Service {
    manifest: Manifest,
    root: PathBuf,
    store: LocalStore,
    pending: Mutex<HashMap<[u8; 32], Pending>>,
}

impl Service {
    /// Opens an operator-provisioned snapshot, rejecting metadata outside the configured tenant.
    pub fn open(root: &Path, tenant: &str) -> Result<Self, &'static str> {
        let manifest: Manifest = serde_json::from_reader(
            fs::File::open(root.join("manifest.json")).map_err(|_| "hybrid snapshot unavailable")?,
        )
        .map_err(|_| "invalid hybrid manifest")?;
        if manifest.version != 1 || manifest.tenant != tenant || !manifest.files.keys().all(|t| valid_tag(t))
        {
            return Err("invalid hybrid manifest");
        }
        Ok(Self {
            manifest,
            root: root.to_path_buf(),
            store: LocalStore::open(root.join("segments")).map_err(|_| "hybrid store unavailable")?,
            pending: Mutex::new(HashMap::new()),
        })
    }

    fn allowed(&self, who: &Principal, scope: &Scope) -> bool {
        self.manifest.tenant == who.tenant && self.manifest.scope == *scope && who.access.allows(&scope.repo)
    }

    fn issue(&self, who: &Principal, scope: &Scope, now: Instant) -> Option<Challenge> {
        if !self.allowed(who, scope) {
            return None;
        }
        let mut nonce = [0u8; 32];
        getrandom::fill(&mut nonce).ok()?;
        let mut pending = self.pending.lock().ok()?;
        pending.retain(|_, p| p.expires > now);
        if pending.len() >= MAX_PENDING || pending.contains_key(&nonce) {
            return None;
        }
        pending.insert(
            nonce,
            Pending {
                user: who.user.clone(),
                expires: now + TTL,
            },
        );
        Some(Challenge { nonce })
    }

    fn pull(&self, who: &Principal, pull: Pull, now: Instant) -> Option<Vec<Derived>> {
        if !self.allowed(who, &pull.scope) || pull.proofs.len() > MAX_PROOFS {
            return None;
        }
        {
            let mut pending = self.pending.lock().ok()?;
            let p = pending.get(&pull.nonce)?;
            if p.user != who.user || p.expires <= now {
                return None;
            }
            pending.remove(&pull.nonce);
        }
        let mut seen = std::collections::HashSet::new();
        Some(
            pull.proofs
                .into_iter()
                .filter(|p| seen.insert(p.tag.clone()))
                .filter_map(|p| self.verified(pull.nonce, p))
                .collect(),
        )
    }

    fn verified(&self, nonce: [u8; 32], proof: Proof) -> Option<Derived> {
        let file = self.manifest.files.get(&proof.tag)?;
        let object = fs::File::open(self.root.join("blobs").join(file.blob.to_hex())).ok()?;
        let mut blob = Vec::new();
        object.take((MAX_BLOB + 1) as u64).read_to_end(&mut blob).ok()?;
        if blob.len() > MAX_BLOB
            || blake3::hash(&blob) != blake3::Hash::from(file.blob.0)
            || blake3::Hash::from(prove(&nonce, &proof.tag, &blob)) != blake3::Hash::from(proof.value)
        {
            return None;
        }
        let mut objects = Vec::new();
        let mut total = 0usize;
        for key in &file.segments {
            let object = self.store.get_raw(key).ok()??;
            total = total.checked_add(object.len())?;
            if total > MAX_SEGMENTS {
                return None;
            }
            objects.push((*key, object));
        }
        Some(Derived {
            tag: proof.tag,
            objects,
        })
    }

    /// Routes for the hybrid API. Authentication runs before decoding any request body.
    pub fn router(
        self: Arc<Self>,
        audit: Arc<dyn AuditLog>,
        authenticate: impl Fn(&mut Request) -> Option<Principal> + Send + Sync + 'static,
    ) -> Router {
        let auth: Arc<Authenticate> = Arc::new(authenticate);
        Router::new()
            .route("/hybrid/challenge", post(challenge))
            .route("/hybrid/pull", post(redeem))
            .with_state(Http {
                service: self,
                auth,
                audit,
            })
    }
}

type Authenticate = dyn Fn(&mut Request) -> Option<Principal> + Send + Sync;
#[derive(Clone)]
struct Http {
    service: Arc<Service>,
    auth: Arc<Authenticate>,
    audit: Arc<dyn AuditLog>,
}

async fn handle<T, R>(
    state: Http,
    request: Request,
    action: &'static str,
    f: impl FnOnce(&Service, &Principal, T, Instant) -> Option<R> + Send + 'static,
) -> Response
where
    T: serde::de::DeserializeOwned + Send + 'static,
    R: Serialize + Send + 'static,
{
    let (mut parts, body) = request.into_parts();
    let Ok(Ok(bytes)) =
        tokio::time::timeout(Duration::from_secs(10), axum::body::to_bytes(body, 128 * 1024)).await
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    // Never use caller-supplied repository or log identifiers from MCP headers.
    parts.headers.remove("x-cerag-run-id");
    parts.headers.remove("x-cerag-repo");
    let response = tokio::task::spawn_blocking(move || {
        let mut request = Request::from_parts(parts, Body::empty());
        let who = (state.auth)(&mut request).ok_or(StatusCode::UNAUTHORIZED)?;
        let payload = serde_json::from_slice(&bytes);
        let response = payload.map_err(|_| StatusCode::BAD_REQUEST).and_then(|payload| {
            f(&state.service, &who, payload, Instant::now()).ok_or(StatusCode::NOT_FOUND)
        });
        if state
            .audit
            .append(AuditEvent {
                action: action.into(),
                actor: format!("user:{}", who.user),
                outcome: if response.is_ok() { "ok" } else { "denied" }.into(),
                ..Default::default()
            })
            .is_err()
        {
            tracing::error!(target: "cerag::alerts", kind = "audit", "hybrid audit unavailable");
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        response
    })
    .await;
    match response {
        Ok(Ok(value)) => ([(header::CACHE_CONTROL, "no-store")], Json(value)).into_response(),
        Ok(Err(status)) => status.into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn challenge(State(state): State<Http>, req: Request) -> Response {
    handle(state, req, "hybrid.challenge", |service, who, scope, now| {
        service.issue(who, &scope, now)
    })
    .await
}

async fn redeem(State(state): State<Http>, req: Request) -> Response {
    handle(state, req, "hybrid.pull", Service::pull).await
}

/// Serves a hybrid router over a bound listener.
pub async fn serve(listener: tokio::net::TcpListener, router: Router) -> std::io::Result<()> {
    axum::serve(listener, router).await
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "github.com/org/project";
    const BODY: &[u8] = b"indexed commit bytes";
    const KEY: [u8; 32] = [1; 32];

    struct Fixture {
        _temp: tempfile::TempDir,
        service: Service,
        who: Principal,
        scope: Scope,
        tag: String,
        key: SegmentKey,
    }

    fn fixture() -> Fixture {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let store = LocalStore::open(root.join("segments")).unwrap();
        let key = SegmentKey([9; 32]);
        store
            .put_raw(&key, &cerag_cas::seal(b"derived content").unwrap())
            .unwrap();
        store.flush().unwrap();
        let blob = SegmentKey(*blake3::hash(BODY).as_bytes());
        fs::create_dir(root.join("blobs")).unwrap();
        fs::write(root.join("blobs").join(blob.to_hex()), BODY).unwrap();
        let scope = Scope {
            repo: REPO.into(),
            generation: "g-test".into(),
        };
        let tag = tag_path(&KEY, REPO, "confidential/component.rs").unwrap();
        let manifest = Manifest {
            version: 1,
            tenant: "tenant-a".into(),
            scope: scope.clone(),
            files: [(
                tag.clone(),
                File {
                    blob,
                    segments: vec![key],
                },
            )]
            .into(),
        };
        let meta = serde_json::to_string(&manifest).unwrap();
        assert!(!meta.contains("confidential"));
        assert!(!meta.contains("component.rs"));
        fs::write(root.join("manifest.json"), meta).unwrap();
        assert!(Service::open(root, "tenant-b").is_err());
        let service = Service::open(root, "tenant-a").unwrap();
        Fixture {
            _temp: temp,
            service,
            scope,
            tag,
            key,
            who: Principal {
                user: "user-a".into(),
                tenant: "tenant-a".into(),
                access: ReadScope::only([REPO.into()]),
            },
        }
    }

    fn proof(nonce: [u8; 32], tag: &str, blob: &[u8]) -> Proof {
        Proof {
            tag: tag.into(),
            value: prove(&nonce, tag, blob),
        }
    }

    fn correct(f: &Fixture, nonce: [u8; 32]) -> Pull {
        Pull {
            scope: f.scope.clone(),
            nonce,
            proofs: vec![proof(nonce, &f.tag, BODY)],
        }
    }

    #[test]
    fn mixed_proofs_return_only_the_proven_and_exported_file() {
        let f = fixture();
        let now = Instant::now();
        for non_possession in [b"modified".as_slice(), blake3::hash(BODY).as_bytes()] {
            let nonce = f.service.issue(&f.who, &f.scope, now).unwrap().nonce;
            assert!(
                f.service
                    .pull(
                        &f.who,
                        Pull {
                            scope: f.scope.clone(),
                            nonce,
                            proofs: vec![proof(nonce, &f.tag, non_possession)],
                        },
                        now
                    )
                    .unwrap()
                    .is_empty()
            );
        }
        let nonce = f.service.issue(&f.who, &f.scope, now).unwrap().nonce;
        let mut batch = correct(&f, nonce);
        let withheld = tag_path(&KEY, REPO, "confidential/sensitive.env").unwrap();
        batch.proofs.push(proof(nonce, &withheld, BODY));
        batch
            .proofs
            .push(proof(nonce, "confidential/never-indexed.rs", BODY));
        let found = f.service.pull(&f.who, batch, now).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].tag, f.tag);
        assert_eq!(found[0].objects[0].0, f.key);
        assert_eq!(
            cerag_cas::open(&found[0].objects[0].1).unwrap(),
            b"derived content"
        );
        let response = serde_json::to_string(&found).unwrap();
        for secret in [
            "confidential",
            "component.rs",
            "sensitive.env",
            "never-indexed.rs",
        ] {
            assert!(!response.contains(secret));
        }
        assert!(f.service.pull(&f.who, correct(&f, nonce), now).is_none());
    }

    #[test]
    fn nonce_checks_identity_scope_and_expiry_and_rechecks_permissions() {
        let f = fixture();
        let now = Instant::now();
        let nonce = f.service.issue(&f.who, &f.scope, now).unwrap().nonce;
        let mut impostor = Principal {
            user: "other-user".into(),
            tenant: f.who.tenant.clone(),
            access: f.who.access.clone(),
        };
        assert!(f.service.pull(&impostor, correct(&f, nonce), now).is_none());
        impostor.user = f.who.user.clone();
        impostor.tenant = "tenant-b".into();
        assert!(f.service.pull(&impostor, correct(&f, nonce), now).is_none());
        impostor.tenant = f.who.tenant.clone();
        impostor.access = ReadScope::none();
        assert!(f.service.issue(&impostor, &f.scope, now).is_none());
        assert!(f.service.pull(&impostor, correct(&f, nonce), now).is_none());
        let mut wrong = correct(&f, nonce);
        wrong.scope.generation = "another-generation".into();
        assert!(f.service.pull(&f.who, wrong, now).is_none());
        let mut wrong = correct(&f, nonce);
        wrong.scope.repo = "github.com/org/other".into();
        assert!(f.service.pull(&f.who, wrong, now).is_none());
        assert_eq!(f.service.pull(&f.who, correct(&f, nonce), now).unwrap().len(), 1);

        let expired = f.service.issue(&f.who, &f.scope, now).unwrap().nonce;
        assert!(f.service.pull(&f.who, correct(&f, expired), now + TTL).is_none());
    }

    #[test]
    fn path_tokens_preserve_directory_prefixes_and_are_repository_scoped() {
        let tag = tag_path(&KEY, REPO, "confidential/one.rs").unwrap();
        let sibling = tag_path(&KEY, REPO, "confidential/two.rs").unwrap();
        assert_eq!(tag.split_once('/').unwrap().0, sibling.split_once('/').unwrap().0);
        assert_ne!(tag, sibling);
        let (parent, leaf) = tag.split_once('/').unwrap();
        let public_parent = SegmentKey::from_hex(parent).unwrap().0;
        assert_ne!(
            blake3::keyed_hash(&public_parent, b"one.rs").to_hex().as_str(),
            leaf
        );
        assert_ne!(tag, tag_path(&KEY, "other-repo", "confidential/one.rs").unwrap());
        assert!(tag_path(&KEY, REPO, "../outside").is_none());
        assert!(tag_path(&KEY, REPO, "src/.git/config").is_none());
        let too_deep = format!("{}file.rs", "d/".repeat(64));
        assert!(tag_path(&KEY, REPO, &too_deep).is_none());
    }

    #[test]
    fn route_refusals_and_audit_do_not_echo_submitted_paths() {
        let f = fixture();
        let service = Arc::new(f.service);
        let audit = Arc::new(cerag_authz::audit::MemoryAudit::default());
        let scope = f.scope.clone();
        let auth = Arc::new(move |_: &mut Request| {
            Some(Principal {
                user: f.who.user.clone(),
                tenant: f.who.tenant.clone(),
                access: f.who.access.clone(),
            })
        });
        let state = Http {
            service,
            audit: audit.clone(),
            auth,
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let request = Request::new(Body::from("accidentally/submitted/path.rs"));
            let response = challenge(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(
                axum::body::to_bytes(response.into_body(), 4096)
                    .await
                    .unwrap()
                    .is_empty()
            );
            let request = Request::new(Body::from(serde_json::to_vec(&scope).unwrap()));
            let response = challenge(State(state.clone()), request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096).await.unwrap();
            let c: Challenge = serde_json::from_slice(&body).unwrap();
            let payload = Pull {
                scope,
                nonce: c.nonce,
                proofs: vec![proof(c.nonce, "private/path.rs", BODY)],
            };
            let request = Request::new(Body::from(serde_json::to_vec(&payload).unwrap()));
            let response = redeem(State(state), request).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                axum::body::to_bytes(response.into_body(), 4096).await.unwrap(),
                "[]"
            );
        });
        let entries = serde_json::to_string(&audit.read(0, 10).unwrap()).unwrap();
        assert!(entries.contains("hybrid.pull"));
        assert!(entries.contains("denied"));
        assert!(!entries.contains("path.rs"));
        assert!(!entries.contains("derived content"));
    }

    #[test]
    #[ignore = "host loopback sockets are required to exercise the hybrid HTTP handlers"]
    fn hybrid_http_rejects_without_echoing_request_or_derived_data() {
        let f = fixture();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let listener =
            runtime.block_on(async { tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap() });
        let url = format!("http://{}", listener.local_addr().unwrap());
        let scope = f.scope.clone();
        let audit = Arc::new(cerag_authz::audit::MemoryAudit::default());
        let router = Arc::new(f.service).router(audit.clone(), move |req| {
            let header = req.headers_mut().remove(header::AUTHORIZATION)?;
            (header == "Bearer test").then(|| Principal {
                user: f.who.user.clone(),
                tenant: f.who.tenant.clone(),
                access: f.who.access.clone(),
            })
        });
        let task = runtime.spawn(serve(listener, router));
        let client = reqwest::blocking::Client::builder()
            .tls_backend_preconfigured(cerag_connectors::tls::client_config(None).unwrap())
            .no_proxy()
            .build()
            .unwrap();
        let challenge = format!("{url}/hybrid/challenge");
        let res = client.post(&challenge).body("private/path.rs").send().unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        assert!(res.text().unwrap().is_empty());
        let res = client
            .post(&challenge)
            .bearer_auth("test")
            .body("private/path.rs")
            .send()
            .unwrap();
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
        assert!(res.text().unwrap().is_empty());
        let res = client
            .post(&challenge)
            .bearer_auth("test")
            .body(serde_json::to_vec(&scope).unwrap())
            .send()
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let challenge: Challenge = serde_json::from_str(&res.text().unwrap()).unwrap();
        let pull = Pull {
            scope,
            nonce: challenge.nonce,
            proofs: vec![proof(challenge.nonce, &f.tag, b"modified")],
        };
        let res = client
            .post(format!("{url}/hybrid/pull"))
            .bearer_auth("test")
            .body(serde_json::to_vec(&pull).unwrap())
            .send()
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.text().unwrap(), "[]");
        let entries = serde_json::to_string(&audit.read(0, 10).unwrap()).unwrap();
        assert!(entries.contains("hybrid.pull"));
        for private in [
            "private/path.rs",
            "confidential",
            "derived content",
            "component.rs",
        ] {
            assert!(!entries.contains(private));
        }
        task.abort();
    }
}
