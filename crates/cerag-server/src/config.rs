//! Server configuration (BP-22): where one tenant's catalogue, segments, cache and keys live.
//!
//! A TOML file. Secrets are never in it: the object-storage keys and the Postgres password are read
//! from environment variables it names (Kubernetes secrets in the Helm chart).
//!
//! ```toml
//! [tenant]
//! name = "acme"
//! kms_key_ref = "kek-acme-1"
//! region = "eu-west-1"
//!
//! [catalog]
//! postgres = "host=db.internal user=cerag dbname=cerag sslmode=require"
//! password_env = "CERAG_PG_PASSWORD"
//!
//! [objects]
//! endpoint = "https://s3.eu-west-1.amazonaws.com"
//! region = "eu-west-1"
//! bucket = "cerag-segments"
//!
//! [cache]
//! dir = "/var/cache/cerag"
//! max_bytes = 10737418240
//!
//! [keys]
//! kms_dir = "/var/lib/cerag/kms"   # key-encryption keys; wrapped data keys live in the bucket
//!
//! [gc]
//! keep = 5
//! grace_secs = 3600
//!
//! [auth]                          # MCP over HTTP as an OAuth 2.1 resource server (BP-24)
//! resource = "https://cerag.acme.example/mcp"
//! sensitive = ["github.com/acme/payments"]
//! [[auth.issuer]]
//! issuer = "https://login.acme.example"
//! login_claims = { "github.com" = "github_login" }
//!
//! [retention]                     # days; 0 keeps forever (SEC-063)
//! observations_days = 30
//!
//! [governance]
//! pseudonym_key_env = "CERAG_PSEUDONYM_KEY"   # set to pseudonymise authors (ING-047)
//! ```

use crate::cache::CachedStore;
use crate::crypt::WrappedKeys;
use crate::crypt::{DataKey, EncryptedStore, FileKeys, LocalKms};
use crate::pg::{PgCatalog, Tenant};
use crate::s3::{S3, S3Config, S3Keys, S3Store};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// A tenant's segment store: encrypted, over the cache, over object storage.
pub type TenantStore = EncryptedStore<CachedStore<S3Store>>;

/// The configuration file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    /// The tenant served.
    pub tenant: TenantConfig,
    /// The generation catalogue.
    pub catalog: CatalogConfig,
    /// Segments in object storage.
    pub objects: ObjectsConfig,
    /// The local segment cache.
    pub cache: CacheConfig,
    /// Key-encryption keys and wrapped data keys.
    pub keys: KeysConfig,
    /// Retention for garbage collection.
    #[serde(default)]
    pub gc: GcConfig,
    /// The event pipeline (BP-23): `cerag server run`.
    pub pipeline: Option<PipelineConfig>,
    /// Code hosts.
    #[serde(default, rename = "connector")]
    pub connectors: Vec<ConnectorConfig>,
    /// The OAuth 2.1 resource server for MCP over HTTP (BP-24).
    pub auth: Option<cerag_authz::AuthConfig>,
    /// Retention schedules (SEC-063).
    #[serde(default)]
    pub retention: crate::governance::Retention,
    /// Privacy policy (ING-047).
    #[serde(default)]
    pub governance: GovernanceConfig,
    /// Query nodes and federation (BP-26).
    pub fleet: Option<FleetConfig>,
    /// Region pinning (BP-26, SEC-062).
    pub residency: Option<crate::fleet::residency::ResidencyConfig>,
    /// The model gateway: providers, approvals, external-processing policy (BP-29).
    pub models: Option<cerag_models::config::ModelsConfig>,
}

/// `[fleet]`: query nodes, the cold tier, federation, quotas and backpressure (BP-26).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetConfig {
    /// This process's node name (`cerag server node`).
    pub node: Option<String>,
    /// Where a node serves calls.
    #[serde(default = "node_listen")]
    pub listen: String,
    /// The variable holding the key nodes authenticate calls with (at least 32 bytes).
    #[serde(default = "node_key_env")]
    pub key_env: String,
    /// The fleet's nodes.
    #[serde(default, rename = "nodes")]
    pub nodes: Vec<NodeConfig>,
    /// Owners per unit (NFR-033).
    #[serde(default = "two")]
    pub replicas: usize,
    /// Fan-out deadline.
    #[serde(default = "deadline_ms")]
    pub deadline_ms: u64,
    /// The cold tier on each node.
    #[serde(default)]
    pub cold: ColdConfig,
    /// Quotas (INC-083).
    #[serde(default)]
    pub quotas: crate::fleet::quota::QuotaConfig,
    /// Backpressure thresholds (INC-082).
    #[serde(default)]
    pub backpressure: crate::fleet::pressure::Thresholds,
    /// Bulk-change detection (INC-084).
    #[serde(default)]
    pub bulk: crate::fleet::bulk::BulkPolicy,
    /// Registry metadata for the package catalogue: JSON lines of
    /// [`cerag_catalog::packages::RegistryEntry`] (INC-040).
    pub registry_file: Option<PathBuf>,
}

/// One query node.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeConfig {
    /// Name.
    pub name: String,
    /// `https://host:port` (plain HTTP to loopback only, unless `allow_plaintext`).
    pub url: String,
    /// Its region.
    pub region: String,
    /// Allow plain HTTP to a host that is not this machine (behind a TLS-terminating mesh).
    #[serde(default)]
    pub allow_plaintext: bool,
}

/// `[fleet.cold]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ColdConfig {
    /// Directory on local NVMe (default: `<cache.dir>/cold`).
    pub dir: Option<PathBuf>,
    /// All namespaces, bytes.
    pub disk_bytes: Option<u64>,
    /// One namespace, bytes.
    pub namespace_bytes: Option<u64>,
    /// Decoded shards in memory, bytes.
    pub memory_bytes: Option<u64>,
}

fn node_listen() -> String {
    "0.0.0.0:7443".into()
}
fn node_key_env() -> String {
    "CERAG_NODE_KEY".into()
}
fn two() -> usize {
    2
}
fn deadline_ms() -> u64 {
    2_000
}

/// `[governance]`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GovernanceConfig {
    /// The variable holding the tenant's pseudonymisation key; set it to store and show authors as
    /// pseudonyms.
    pub pseudonym_key_env: Option<String>,
}

/// `[pipeline]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PipelineConfig {
    /// NATS JetStream `host:port`; `memory` runs the bus in process (one replica only).
    pub nats: String,
    /// Where the webhook gateway listens (`0.0.0.0:8080`). Deliveries are authenticated by their
    /// signatures, so any address may be used.
    pub listen: String,
    /// Bare mirrors of the repositories.
    pub mirrors: PathBuf,
    /// Repositories to reconcile (`github.com/acme/shop`).
    #[serde(default)]
    pub repos: Vec<String>,
    /// Seconds between reconciliations.
    #[serde(default = "ten_minutes")]
    pub reconcile_secs: u64,
    /// Index every branch, not only the default.
    #[serde(default)]
    pub all_branches: bool,
    /// Live pull-request overlays per repository.
    #[serde(default = "fifty")]
    pub max_overlays: usize,
    /// Coalescing window in milliseconds.
    #[serde(default = "two_seconds")]
    pub coalesce_ms: u64,
    /// Repositories the tenant may index (a quota, BP-25); unset is unlimited.
    #[serde(default)]
    pub max_repos: Option<usize>,
    /// Freshness thresholds for alarms (INC-050).
    #[serde(default)]
    pub freshness: cerag_catalog::freshness::Policy,
    /// Seconds between freshness checks (and audit samples).
    #[serde(default = "thirty")]
    pub watch_secs: u64,
    /// Files the audit sampler recomputes per round (INC-052); 0 turns it off.
    #[serde(default = "twenty")]
    pub audit_files: usize,
}

fn thirty() -> u64 {
    30
}
fn twenty() -> usize {
    20
}

fn ten_minutes() -> u64 {
    600
}
fn fifty() -> usize {
    50
}
fn two_seconds() -> u64 {
    2000
}

/// `[[connector]]`: a code host. Secrets come from the environment variables named here.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectorConfig {
    /// `github` or `gitlab`.
    pub kind: String,
    /// Host name, as in repository names (`github.com`).
    pub host: String,
    /// API base (`https://api.github.com`, `https://HOST/api/v4`).
    pub api: String,
    /// Git base for clones (`https://github.com`); default `https://<host>`.
    pub git_base: Option<String>,
    /// GitHub App ID.
    pub app_id: Option<u64>,
    /// GitHub App installation ID.
    pub installation_id: Option<u64>,
    /// Variable holding the GitHub App private key (PEM).
    pub private_key_env: Option<String>,
    /// Variable holding a token (GitLab, or a GitHub token instead of an App).
    pub token_env: Option<String>,
    /// Variable holding the webhook secret.
    pub webhook_secret_env: String,
    /// An extra certificate authority (PEM).
    pub ca_file: Option<PathBuf>,
}

impl ConnectorConfig {
    /// The connector, with secrets from the environment.
    pub fn build(&self) -> Result<std::sync::Arc<dyn cerag_connectors::Connector>, String> {
        use cerag_connectors::github::{GitHub, GitHubAuth, GitHubConfig};
        use cerag_connectors::gitlab::{GitLab, GitLabConfig};
        let secret = env(&self.webhook_secret_env)?;
        let token = self.token_env.as_deref().map(env).transpose()?;
        let git_base = self
            .git_base
            .clone()
            .unwrap_or_else(|| format!("https://{}", self.host));
        Ok(match self.kind.as_str() {
            "github" => {
                let auth = match (self.app_id, self.installation_id, &self.private_key_env, token) {
                    (Some(app_id), Some(installation_id), Some(key), _) => GitHubAuth::App {
                        app_id,
                        installation_id,
                        private_key_pem: env(key)?,
                    },
                    (_, _, _, Some(t)) => GitHubAuth::Token(t),
                    _ => {
                        return Err(format!(
                            "connector {}: set app_id, installation_id and private_key_env, or token_env",
                            self.host
                        ));
                    }
                };
                std::sync::Arc::new(
                    GitHub::new(GitHubConfig {
                        host: self.host.clone(),
                        api: self.api.clone(),
                        auth,
                        webhook_secret: Some(secret),
                        ca_file: self.ca_file.clone(),
                        git_base,
                    })
                    .map_err(|e| e.to_string())?,
                )
            }
            "gitlab" => std::sync::Arc::new(
                GitLab::new(GitLabConfig {
                    host: self.host.clone(),
                    api: self.api.clone(),
                    token,
                    webhook_secret: Some(secret),
                    ca_file: self.ca_file.clone(),
                    git_base,
                })
                .map_err(|e| e.to_string())?,
            ),
            other => return Err(format!("unknown connector kind `{other}`")),
        })
    }
}

/// `[tenant]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TenantConfig {
    /// Name.
    pub name: String,
    /// The KEK that wraps the tenant's data keys.
    pub kms_key_ref: String,
    /// Region its data lives in.
    pub region: String,
}

/// `[catalog]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogConfig {
    /// A Postgres connection string in `key=value` form, without the password.
    pub postgres: String,
    /// The environment variable holding the password, if any.
    pub password_env: Option<String>,
}

/// `[objects]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectsConfig {
    /// `https://host[:port]`.
    pub endpoint: String,
    /// Signing region.
    #[serde(default = "us_east_1")]
    pub region: String,
    /// Bucket.
    pub bucket: String,
    /// Environment variable holding the access key ID.
    #[serde(default = "access_env")]
    pub access_key_env: String,
    /// Environment variable holding the secret key.
    #[serde(default = "secret_env")]
    pub secret_key_env: String,
    /// An extra certificate authority (PEM) to trust.
    pub ca_file: Option<PathBuf>,
    /// Allow plain HTTP to a host that is not this machine.
    #[serde(default)]
    pub allow_plaintext: bool,
}

fn us_east_1() -> String {
    "us-east-1".into()
}
fn access_env() -> String {
    "CERAG_S3_ACCESS_KEY".into()
}
fn secret_env() -> String {
    "CERAG_S3_SECRET_KEY".into()
}

/// `[cache]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CacheConfig {
    /// Directory on local disk.
    pub dir: PathBuf,
    /// Size limit in bytes.
    #[serde(default = "ten_gib")]
    pub max_bytes: u64,
}

fn ten_gib() -> u64 {
    10 << 30
}

/// `[keys]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysConfig {
    /// Directory of key-encryption keys ([`LocalKms`]; a hosted KMS replaces it).
    pub kms_dir: PathBuf,
    /// Directory of wrapped data keys; unset, they live in the bucket beside the segments
    /// ([`S3Keys`]), which is what several nodes need.
    pub wrapped_dir: Option<PathBuf>,
}

/// `[gc]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GcConfig {
    /// Generations kept per ref, counting the current one.
    #[serde(default = "five")]
    pub keep: usize,
    /// Unreferenced objects younger than this many seconds are kept.
    #[serde(default = "hour")]
    pub grace_secs: u64,
}

fn five() -> usize {
    5
}
fn hour() -> u64 {
    3600
}

impl Default for GcConfig {
    fn default() -> Self {
        Self {
            keep: five(),
            grace_secs: hour(),
        }
    }
}

fn host_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split('/').next().unwrap_or(rest);
    match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    }
}

fn env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_| format!("environment variable {name} is not set"))
}

impl ServerConfig {
    /// Reads and checks a configuration file.
    pub fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Parses and checks a configuration.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if c.catalog.postgres.contains("password=") {
            return Err(
                "put the Postgres password in the variable named by password_env, not in the file".into(),
            );
        }
        if c.catalog.postgres.contains("://") && c.catalog.password_env.is_some() {
            return Err("password_env needs the key=value connection form".into());
        }
        if let (Some(_), Some(p)) = (&c.auth, &c.pipeline)
            && p.reconcile_secs > 3600
        {
            return Err(
                "with [auth], reconcile_secs must be at most 3600: reconciliation bounds revocation (SEC-024)".into(),
            );
        }
        if let Some(f) = &c.fleet {
            let mut names: Vec<&str> = f.nodes.iter().map(|n| n.name.as_str()).collect();
            names.sort();
            if names.windows(2).any(|w| w[0] == w[1]) {
                return Err("[fleet] node names must be unique".into());
            }
            if f.replicas == 0 {
                return Err("[fleet] replicas must be at least 1".into());
            }
            for n in &f.nodes {
                let host = host_of(&n.url);
                if !n.url.starts_with("https://") && !(crate::tls::is_loopback(host) || n.allow_plaintext) {
                    return Err(format!(
                        "[fleet] node {} must use https:// (or allow_plaintext)",
                        n.name
                    ));
                }
            }
        }
        if let Some(m) = &c.models {
            m.validate()?;
        }
        if let Some(r) = &c.residency {
            let mut placements = vec![
                crate::fleet::residency::Placement {
                    what: format!("tenant {}", c.tenant.name),
                    region: c.tenant.region.clone(),
                },
                crate::fleet::residency::Placement {
                    what: "object storage".into(),
                    region: c.objects.region.clone(),
                },
            ];
            for n in c.fleet.iter().flat_map(|f| &f.nodes) {
                placements.push(crate::fleet::residency::Placement {
                    what: format!("node {}", n.name),
                    region: n.region.clone(),
                });
            }
            crate::fleet::residency::check(r, &placements)?;
        }
        if let Some(a) = &c.auth {
            if a.issuers.is_empty() {
                return Err("[auth] needs at least one [[auth.issuer]]".into());
            }
            if !a.resource.starts_with("https://") && !crate::tls::is_loopback(host_of(&a.resource)) {
                return Err("[auth] resource must be an https URL".into());
            }
        }
        Ok(c)
    }

    /// The author pseudonymiser, when the policy names a key.
    pub fn pseudonymiser(&self) -> Result<Option<cerag_authz::Pseudonymiser>, String> {
        match &self.governance.pseudonym_key_env {
            None => Ok(None),
            Some(var) => cerag_authz::Pseudonymiser::new(env(var)?.as_bytes()).map(Some),
        }
    }

    /// The Postgres connection string, with the password from the environment.
    pub fn postgres_url(&self) -> Result<String, String> {
        let mut url = self.catalog.postgres.clone();
        if let Some(var) = &self.catalog.password_env {
            let pw = env(var)?;
            url.push_str(&format!(
                " password='{}'",
                pw.replace('\\', "\\\\").replace('\'', "\\'")
            ));
        }
        Ok(url)
    }

    /// The tenant's catalogue.
    pub fn catalog(&self) -> Result<PgCatalog, String> {
        PgCatalog::connect(
            &self.postgres_url()?,
            &Tenant {
                name: self.tenant.name.clone(),
                kms_key_ref: self.tenant.kms_key_ref.clone(),
                region: self.tenant.region.clone(),
            },
        )
        .map_err(|e| e.to_string())
    }

    /// The object-storage client configuration, with keys from the environment.
    pub fn s3(&self) -> Result<S3Config, String> {
        let o = &self.objects;
        Ok(S3Config {
            endpoint: o.endpoint.clone(),
            region: o.region.clone(),
            bucket: o.bucket.clone(),
            access_key: env(&o.access_key_env)?,
            secret_key: env(&o.secret_key_env)?,
            ca_file: o.ca_file.clone(),
            allow_plaintext: o.allow_plaintext,
        })
    }

    /// The KMS.
    pub fn kms(&self) -> LocalKms {
        LocalKms::new(&self.keys.kms_dir)
    }

    /// Where wrapped data keys live.
    pub fn wrapped(&self) -> Result<Box<dyn WrappedKeys>, String> {
        Ok(match &self.keys.wrapped_dir {
            Some(d) => Box::new(FileKeys(d.clone())),
            None => Box::new(S3Keys(S3::new(self.s3()?).map_err(|e| e.to_string())?)),
        })
    }

    /// The tenant's segment store. `tenant_id` is the catalogue's ID for the tenant (its object prefix).
    pub fn store(&self, tenant_id: &str) -> Result<TenantStore, String> {
        let s3 = S3::new(self.s3()?).map_err(|e| e.to_string())?;
        s3.ensure_bucket().map_err(|e| e.to_string())?;
        let wrapped = self.wrapped()?;
        let cached = CachedStore::new(
            S3Store::new(s3, tenant_id),
            self.cache.dir.join(tenant_id),
            self.cache.max_bytes,
        )
        .map_err(|e| e.to_string())?;
        let key = DataKey::load_or_create(&self.kms(), &self.tenant.kms_key_ref, tenant_id, wrapped.as_ref())
            .map_err(|e| e.to_string())?;
        Ok(EncryptedStore::new(cached, key))
    }

    /// The tenant's objects in object storage (below encryption) and its data key: what a query node's
    /// cold tier reads (BP-26).
    pub fn origin(&self, tenant_id: &str) -> Result<(S3Store, DataKey), String> {
        let s3 = S3::new(self.s3()?).map_err(|e| e.to_string())?;
        let wrapped = self.wrapped()?;
        let key = DataKey::load_or_create(&self.kms(), &self.tenant.kms_key_ref, tenant_id, wrapped.as_ref())
            .map_err(|e| e.to_string())?;
        Ok((S3Store::new(s3, tenant_id), key))
    }

    /// The fleet's node key, from the variable `[fleet] key_env` names.
    pub fn node_key(&self) -> Result<Vec<u8>, String> {
        let f = self
            .fleet
            .as_ref()
            .ok_or("the configuration has no [fleet] section")?;
        let k = env(&f.key_env)?.into_bytes();
        if k.len() < 32 {
            return Err(format!("{} must hold at least 32 bytes", f.key_env));
        }
        Ok(k)
    }

    /// Registry metadata for the package catalogue, if configured.
    pub fn registry(&self) -> Result<Vec<cerag_catalog::packages::RegistryEntry>, String> {
        let Some(path) = self.fleet.as_ref().and_then(|f| f.registry_file.as_ref()) else {
            return Ok(Vec::new());
        };
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        text.lines()
            .filter(|l| !l.trim().is_empty())
            .enumerate()
            .map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("{}:{}: {e}", path.display(), i + 1)))
            .collect()
    }

    /// The cold tier's options.
    pub fn cold_options(&self) -> crate::fleet::cold::ColdOptions {
        let c = self.fleet.as_ref().map(|f| f.cold.clone()).unwrap_or_default();
        let mut o =
            crate::fleet::cold::ColdOptions::new(c.dir.unwrap_or_else(|| self.cache.dir.join("cold")));
        if let Some(v) = c.disk_bytes {
            o.disk_bytes = v;
        }
        if let Some(v) = c.namespace_bytes {
            o.namespace_bytes = v;
        }
        if let Some(v) = c.memory_bytes {
            o.memory_bytes = v;
        }
        o
    }

    /// The retention policy.
    pub fn gc_policy(&self) -> cerag_catalog::GcPolicy {
        cerag_catalog::GcPolicy {
            keep: self.gc.keep,
            grace: std::time::Duration::from_secs(self.gc.grace_secs),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[tenant]
name = "acme"
kms_key_ref = "kek-1"
region = "local"

[catalog]
postgres = "host=localhost user=cerag dbname=cerag"
password_env = "CERAG_TEST_PG_PASSWORD_UNSET"

[objects]
endpoint = "https://localhost:9000"
bucket = "cerag"

[cache]
dir = "/tmp/cache"

[keys]
kms_dir = "/tmp/kms"
"#;

    #[test]
    fn parses_with_defaults_and_keeps_secrets_out() {
        let c = ServerConfig::parse(EXAMPLE).unwrap();
        assert_eq!(c.objects.region, "us-east-1");
        assert_eq!(c.objects.access_key_env, "CERAG_S3_ACCESS_KEY");
        assert_eq!((c.gc.keep, c.gc.grace_secs), (5, 3600));
        assert_eq!(c.cache.max_bytes, 10 << 30);
        assert_eq!(c.keys.wrapped_dir, None, "wrapped keys default to the bucket");
        // The password comes from the environment, and it must be set.
        assert!(
            c.postgres_url()
                .unwrap_err()
                .contains("CERAG_TEST_PG_PASSWORD_UNSET")
        );
        let inline = EXAMPLE.replace("dbname=cerag\"", "dbname=cerag password=x\"");
        assert!(ServerConfig::parse(&inline).unwrap_err().contains("password_env"));
        assert!(ServerConfig::parse(&format!("{EXAMPLE}\nunknown = 1")).is_err());
    }

    #[test]
    fn pipeline_and_connectors_parse_and_need_their_secrets() {
        let text = format!(
            "{EXAMPLE}\n[pipeline]\nnats = \"memory\"\nlisten = \"127.0.0.1:0\"\nmirrors = \"/tmp/m\"\nrepos = [\"github.com/acme/shop\"]\n\n[[connector]]\nkind = \"github\"\nhost = \"github.com\"\napi = \"https://api.github.com\"\ntoken_env = \"CERAG_TEST_UNSET_TOKEN\"\nwebhook_secret_env = \"CERAG_TEST_UNSET_SECRET\"\n"
        );
        let c = ServerConfig::parse(&text).unwrap();
        let p = c.pipeline.as_ref().unwrap();
        assert_eq!((p.reconcile_secs, p.max_overlays, p.coalesce_ms), (600, 50, 2000));
        assert_eq!(c.connectors.len(), 1);
        let Err(e) = c.connectors[0].build() else {
            panic!("built without its secret")
        };
        assert!(e.contains("CERAG_TEST_UNSET_SECRET"), "{e}");
    }

    #[test]
    fn models_parse_and_are_checked() {
        let models = "\n[models]\nexternal_processing = \"embeddings-only\"\nembedding = \"local\"\n[models.repos]\n\"github.com/acme/vault\" = \"none\"\n[[models.provider]]\nname = \"local\"\nkind = \"local\"\ndimensions = 256\ndata_class = \"self-hosted\"\n";
        let c = ServerConfig::parse(&format!("{EXAMPLE}{models}")).unwrap();
        let m = c.models.as_ref().unwrap();
        assert_eq!(
            m.embedding_model().unwrap().info().key(),
            "local/cerag-hash-embed@1"
        );
        let bad = models.replace("embedding = \"local\"", "embedding = \"missing\"");
        assert!(
            ServerConfig::parse(&format!("{EXAMPLE}{bad}"))
                .unwrap_err()
                .contains("unknown provider")
        );
    }

    #[test]
    fn fleet_and_residency_parse_and_are_checked() {
        let fleet = "\n[fleet]\nnode = \"q-1\"\nreplicas = 2\n[[fleet.nodes]]\nname = \"q-1\"\nurl = \"https://q-1:7443\"\nregion = \"local\"\n[[fleet.nodes]]\nname = \"q-2\"\nurl = \"http://127.0.0.1:7444\"\nregion = \"local\"\n[fleet.quotas]\nuser_queries_per_min = 600\n[fleet.backpressure]\nshed_backfill = [100, 60]\n[fleet.cold]\nmemory_bytes = 1024\n";
        let residency = "\n[residency]\nregion = \"local\"\ncatalog_region = \"local\"\n[[residency.providers]]\nname = \"self-hosted\"\nregion = \"local\"\n";
        // Object storage defaults to us-east-1: residency refuses it until it is declared local.
        let text = format!("{EXAMPLE}{fleet}{residency}");
        let e = ServerConfig::parse(&text).unwrap_err();
        assert!(e.contains("object storage is in region us-east-1"), "{e}");
        let text = text.replace("bucket = \"cerag\"", "bucket = \"cerag\"\nregion = \"local\"");
        let c = ServerConfig::parse(&text).unwrap();
        let f = c.fleet.as_ref().unwrap();
        assert_eq!(f.nodes.len(), 2);
        assert_eq!(f.quotas.user_queries_per_min, 600);
        assert_eq!(f.quotas.runs_per_tenant, 100);
        assert_eq!(f.backpressure.shed_backfill, (100, 60));
        assert_eq!(f.bulk.min_files, 5_000);
        let cold = c.cold_options();
        assert_eq!(cold.memory_bytes, 1024);
        assert_eq!(cold.dir, PathBuf::from("/tmp/cache/cold"));
        // A node in another region is refused.
        let other = text.replace(
            "url = \"https://q-1:7443\"\nregion = \"local\"",
            "url = \"https://q-1:7443\"\nregion = \"eu\"",
        );
        assert!(ServerConfig::parse(&other).unwrap_err().contains("node q-1"));
        // Plain HTTP to another host is refused.
        let plain = text.replace("https://q-1:7443", "http://q-1:7443");
        assert!(ServerConfig::parse(&plain).unwrap_err().contains("https"));
        let dup = text.replace("name = \"q-2\"", "name = \"q-1\"");
        assert!(ServerConfig::parse(&dup).unwrap_err().contains("unique"));
    }

    #[test]
    fn auth_retention_and_governance_parse_and_are_checked() {
        let text = format!(
            "{EXAMPLE}\n[auth]\nresource = \"https://cerag.test/mcp\"\nsensitive = [\"github.com/acme/vault\"]\n[[auth.issuer]]\nissuer = \"https://idp.test\"\nlogin_claims = {{ \"github.com\" = \"github_login\" }}\n\n[retention]\nobservations_days = 7\n\n[governance]\npseudonym_key_env = \"CERAG_TEST_UNSET_PSEUDONYM\"\n"
        );
        let c = ServerConfig::parse(&text).unwrap();
        let a = c.auth.as_ref().unwrap();
        assert_eq!(a.issuers[0].required_scopes, ["cerag.read"]);
        assert!(a.client_metadata_documents);
        assert_eq!(c.retention.observations_days, 7);
        assert_eq!(c.retention.ref_history_days, 365);
        assert!(
            c.pseudonymiser()
                .unwrap_err()
                .contains("CERAG_TEST_UNSET_PSEUDONYM")
        );
        let plain = text.replace("https://cerag.test/mcp", "http://cerag.test/mcp");
        assert!(ServerConfig::parse(&plain).unwrap_err().contains("https"));
        assert!(
            ServerConfig::parse(&text.replace("https://cerag.test/mcp", "http://127.0.0.1:8080/mcp")).is_ok()
        );
        let slow = format!(
            "{text}\n[pipeline]\nnats = \"memory\"\nlisten = \"127.0.0.1:0\"\nmirrors = \"/tmp/m\"\nreconcile_secs = 7200\n"
        );
        assert!(ServerConfig::parse(&slow).unwrap_err().contains("SEC-024"));
    }
}
