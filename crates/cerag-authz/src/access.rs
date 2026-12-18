//! Query-time read scopes (SEC-022, SEC-024, SEC-026, SEC-027).
//!
//! Every call carries a [`ReadScope`]: the set of repositories its caller may read. The engine picks a
//! repository only from that set, so unreadable repositories are never opened, searched or counted,
//! and naming one gives the same answer as naming one that does not exist. Every derived item (results,
//! graph edges, counts, context packs, artefacts) comes from the one repository a call resolves to, so
//! it inherits that repository's permission.
//!
//! The [`Resolver`] computes scopes from mirrored permissions. A user's set is reused while the store's
//! epoch is unchanged and for at most `ttl`, so a permission change applies on the next call after it
//! is mirrored. Repositories marked sensitive are also checked live with the host on each call; when
//! the host cannot be reached past the live-check lifetime, the answer is no (fail closed).

use crate::acl::AuthzStore;
use crate::identity::{Identity, Kind};
use crate::paths::Audience;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The repositories a call may read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ReadScope {
    /// Everything this process serves: local mode, where the caller owns the working tree.
    #[default]
    All,
    /// Only these catalogue names.
    Only(Arc<BTreeSet<String>>),
}

impl ReadScope {
    /// Nothing at all.
    pub fn none() -> Self {
        ReadScope::Only(Arc::new(BTreeSet::new()))
    }

    /// Exactly these repositories.
    pub fn only<I: IntoIterator<Item = String>>(repos: I) -> Self {
        ReadScope::Only(Arc::new(repos.into_iter().collect()))
    }

    /// Whether `repo` may be read.
    pub fn allows(&self, repo: &str) -> bool {
        match self {
            ReadScope::All => true,
            ReadScope::Only(s) => s.contains(repo),
        }
    }

    /// How many repositories, when bounded.
    pub fn len(&self) -> Option<usize> {
        match self {
            ReadScope::All => None,
            ReadScope::Only(s) => Some(s.len()),
        }
    }

    /// Whether nothing may be read.
    pub fn is_empty(&self) -> bool {
        self.len() == Some(0)
    }
}

/// A live permission check against the code host, for sensitive repositories.
pub trait LiveCheck: Send + Sync {
    /// Whether the user with these host logins may read `repo` now.
    fn can_read(&self, repo: &str, logins: &BTreeMap<String, String>) -> Result<bool, String>;
}

/// The path-level audience of each readable repository that has path rules (SEC-025), by catalogue
/// name. A repository absent from it is read whole.
pub type PathScope = Arc<BTreeMap<String, Audience>>;

/// A resolved scope, and the break-glass grant it rests on, if any (to be audited).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The scope.
    pub scope: ReadScope,
    /// The grant that opened it: operator access to content (SEC-027).
    pub break_glass: Option<String>,
    /// Path-level audiences inside readable repositories (SEC-025).
    pub paths: PathScope,
}

struct Entry {
    at: Instant,
    epoch: u64,
    repos: Arc<BTreeSet<String>>,
    paths: PathScope,
}

/// Computes read scopes from mirrored permissions.
pub struct Resolver {
    store: Arc<dyn AuthzStore>,
    ttl: Duration,
    sensitive: BTreeSet<String>,
    live: Option<Arc<dyn LiveCheck>>,
    live_ttl: Duration,
    cache: Mutex<HashMap<String, Entry>>,
    live_cache: Mutex<HashMap<(String, String), (Instant, bool)>>,
    now: fn() -> u64,
}

impl std::fmt::Debug for Resolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolver")
            .field("ttl", &self.ttl)
            .field("sensitive", &self.sensitive)
            .finish()
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Resolver {
    /// A resolver over `store`, reusing a user's set for up to `ttl`.
    pub fn new(store: Arc<dyn AuthzStore>, ttl: Duration) -> Self {
        Self {
            store,
            ttl,
            sensitive: BTreeSet::new(),
            live: None,
            live_ttl: Duration::from_secs(60),
            cache: Mutex::new(HashMap::new()),
            live_cache: Mutex::new(HashMap::new()),
            now: unix_now,
        }
    }

    /// Marks repositories sensitive: each call checks them live, trusting an answer for `ttl`.
    pub fn with_live_check(
        mut self,
        sensitive: impl IntoIterator<Item = String>,
        live: Arc<dyn LiveCheck>,
        ttl: Duration,
    ) -> Self {
        self.sensitive = sensitive.into_iter().collect();
        self.live = Some(live);
        self.live_ttl = ttl;
        self
    }

    /// The store.
    pub fn store(&self) -> &Arc<dyn AuthzStore> {
        &self.store
    }

    /// The scope for a call by `id`. Any storage failure yields an empty scope (fail closed).
    pub fn decide(&self, id: &Identity) -> Decision {
        match self.try_decide(id) {
            Ok(d) => d,
            Err(e) => {
                tracing::error!(target: "cerag::alerts", kind = "permission_store", error = %e,
                    "permissions unavailable; denying");
                Decision {
                    scope: ReadScope::none(),
                    break_glass: None,
                    paths: PathScope::default(),
                }
            }
        }
    }

    fn try_decide(&self, id: &Identity) -> Result<Decision, String> {
        match id.kind {
            Kind::Service => {
                // A service has no login on the host: it reads only rules open to every reader.
                let repos: BTreeSet<String> = id.service_repos.iter().cloned().collect();
                let paths = self.audiences(&repos, &BTreeMap::new())?;
                Ok(Decision {
                    scope: ReadScope::only(repos),
                    break_glass: None,
                    paths,
                })
            }
            Kind::Operator => {
                let key = id.key();
                let grants = self.store.grants((self.now)()).map_err(|e| e.0)?;
                let Some(g) = grants.into_iter().find(|g| g.operator == key) else {
                    return Ok(Decision {
                        scope: ReadScope::none(),
                        break_glass: None,
                        paths: PathScope::default(),
                    });
                };
                let scope = if g.repos.is_empty() {
                    ReadScope::only(self.store.mirrored().map_err(|e| e.0)?)
                } else {
                    ReadScope::only(g.repos.iter().cloned())
                };
                // Break-glass reads whole repositories: every use is audited and alerted.
                Ok(Decision {
                    scope,
                    break_glass: Some(g.id),
                    paths: PathScope::default(),
                })
            }
            Kind::User => {
                let (repos, paths) = self.mirrored_for(id)?;
                let repos = self.apply_live(id, repos);
                Ok(Decision {
                    scope: ReadScope::Only(repos),
                    break_glass: None,
                    paths,
                })
            }
        }
    }

    /// The audience in each of `repos` that has path rules, for a caller with these host logins.
    fn audiences(
        &self,
        repos: &BTreeSet<String>,
        logins: &BTreeMap<String, String>,
    ) -> Result<PathScope, String> {
        let mut out = BTreeMap::new();
        for rules in self.store.path_rules().map_err(|e| e.0)? {
            if !repos.contains(&rules.repo) {
                continue;
            }
            // The login on the repository's own host; a repository not mirrored has no readers anyway.
            let host = match self.store.access(&rules.repo).map_err(|e| e.0)? {
                Some(a) => a.host,
                None => rules.repo.split('/').next().unwrap_or_default().to_string(),
            };
            let rules = Arc::new(rules);
            if let Some(a) = rules.audience(logins.get(&host).map(String::as_str)) {
                out.insert(rules.repo.clone(), a);
            }
        }
        Ok(Arc::new(out))
    }

    fn mirrored_for(&self, id: &Identity) -> Result<(Arc<BTreeSet<String>>, PathScope), String> {
        let epoch = self.store.epoch().map_err(|e| e.0)?;
        let key = id.key();
        {
            let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(e) = c.get(&key)
                && e.epoch == epoch
                && e.at.elapsed() < self.ttl
            {
                return Ok((e.repos.clone(), e.paths.clone()));
            }
        }
        let repos = Arc::new(self.store.readable(&id.logins).map_err(|e| e.0)?);
        let paths = self.audiences(&repos, &id.logins)?;
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.len() > 100_000 {
            c.clear();
        }
        c.insert(
            key,
            Entry {
                at: Instant::now(),
                epoch,
                repos: repos.clone(),
                paths: paths.clone(),
            },
        );
        Ok((repos, paths))
    }

    fn apply_live(&self, id: &Identity, repos: Arc<BTreeSet<String>>) -> Arc<BTreeSet<String>> {
        let Some(live) = &self.live else { return repos };
        let checks: Vec<&String> = repos.iter().filter(|r| self.sensitive.contains(*r)).collect();
        if checks.is_empty() {
            return repos;
        }
        let mut denied = BTreeSet::new();
        for repo in checks {
            let key = (id.key(), repo.clone());
            let cached = self
                .live_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .copied();
            let fresh = cached.filter(|(at, _)| at.elapsed() < self.live_ttl);
            let ok = match fresh {
                Some((_, ok)) => ok,
                None => match live.can_read(repo, &id.logins) {
                    Ok(ok) => {
                        self.live_cache
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .insert(key, (Instant::now(), ok));
                        ok
                    }
                    Err(e) => {
                        tracing::warn!(target: "cerag::alerts", kind = "live_check", repo = %repo, error = %e,
                            "the host could not confirm access to a sensitive repository; denying");
                        false
                    }
                },
            };
            if !ok {
                denied.insert(repo.clone());
            }
        }
        if denied.is_empty() {
            repos
        } else {
            Arc::new(repos.difference(&denied).cloned().collect())
        }
    }

    /// Drops every cached set (tests; an administrative refresh).
    pub fn clear(&self) {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.live_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acl::{Grant, MemoryStore, RepoAccess, Visibility};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn user(login: &str) -> Identity {
        Identity {
            issuer: "https://idp.test".into(),
            subject: login.into(),
            client_id: None,
            kind: Kind::User,
            logins: [("github.com".to_string(), login.to_string())].into(),
            service_repos: vec![],
            scopes: vec![],
        }
    }

    fn put(s: &MemoryStore, repo: &str, readers: &[&str]) {
        s.put_access(&RepoAccess {
            repo: repo.into(),
            host: "github.com".into(),
            owner: "acme".into(),
            visibility: Visibility::Private,
            readers: readers.iter().map(|r| r.to_string()).collect(),
            synced_at: 0,
        })
        .unwrap();
    }

    #[test]
    fn a_permission_change_applies_on_the_next_call() {
        let store = Arc::new(MemoryStore::default());
        put(&store, "github.com/acme/a", &["octo"]);
        let r = Resolver::new(store.clone(), Duration::from_secs(3600));
        assert!(r.decide(&user("octo")).scope.allows("github.com/acme/a"));
        put(&store, "github.com/acme/a", &[]);
        assert!(
            !r.decide(&user("octo")).scope.allows("github.com/acme/a"),
            "epoch moved"
        );
        assert!(
            !r.decide(&user("stranger")).scope.allows("github.com/acme/b"),
            "unmirrored is unreadable"
        );
    }

    struct Host {
        up: AtomicBool,
        calls: AtomicUsize,
    }
    impl LiveCheck for Host {
        fn can_read(&self, _repo: &str, l: &BTreeMap<String, String>) -> Result<bool, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if !self.up.load(Ordering::Relaxed) {
                return Err("unreachable".into());
            }
            Ok(l.get("github.com").is_some_and(|x| x == "octo"))
        }
    }

    #[test]
    fn sensitive_repositories_are_checked_live_and_fail_closed() {
        let store = Arc::new(MemoryStore::default());
        put(&store, "github.com/acme/vault", &["octo", "dev"]);
        put(&store, "github.com/acme/plain", &["octo", "dev"]);
        let host = Arc::new(Host {
            up: AtomicBool::new(true),
            calls: AtomicUsize::new(0),
        });
        let r = Resolver::new(store, Duration::from_secs(3600)).with_live_check(
            ["github.com/acme/vault".to_string()],
            host.clone(),
            Duration::from_millis(50),
        );
        assert!(r.decide(&user("octo")).scope.allows("github.com/acme/vault"));
        let dev = r.decide(&user("dev")).scope;
        assert!(
            !dev.allows("github.com/acme/vault"),
            "the host says no, whatever the mirror says"
        );
        assert!(dev.allows("github.com/acme/plain"));
        let calls = host.calls.load(Ordering::Relaxed);
        r.decide(&user("octo"));
        assert_eq!(
            host.calls.load(Ordering::Relaxed),
            calls,
            "answer reused within its lifetime"
        );
        host.up.store(false, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(60));
        assert!(
            !r.decide(&user("octo")).scope.allows("github.com/acme/vault"),
            "fail closed"
        );
        assert!(r.decide(&user("octo")).scope.allows("github.com/acme/plain"));
    }

    #[test]
    fn path_rules_give_each_caller_an_audience_and_changes_apply_at_once() {
        let store = Arc::new(MemoryStore::default());
        put(&store, "github.com/acme/mono", &["octo", "lead"]);
        put(&store, "github.com/acme/plain", &["octo"]);
        let r = Resolver::new(store.clone(), Duration::from_secs(3600));
        assert!(
            r.decide(&user("octo")).paths.is_empty(),
            "no rules: whole repositories"
        );
        store
            .put_path_rules(&crate::paths::PathRules {
                repo: "github.com/acme/mono".into(),
                rules: vec![crate::paths::PathRule {
                    path: "secret/".into(),
                    readers: ["lead".to_string()].into(),
                }],
                source: "test".into(),
                synced_at: 0,
            })
            .unwrap();
        let octo = r.decide(&user("octo"));
        let a = &octo.paths["github.com/acme/mono"];
        assert!(!a.allows("secret/k.py") && a.allows("src/k.py"));
        assert!(!octo.paths.contains_key("github.com/acme/plain"));
        assert!(
            r.decide(&user("lead")).paths.is_empty(),
            "lead reads every rule: the repository's own index"
        );
        let mut svc = user("ci");
        svc.kind = Kind::Service;
        svc.service_repos = vec!["github.com/acme/mono".into()];
        assert!(!r.decide(&svc).paths["github.com/acme/mono"].allows("secret/k.py"));
        assert!(store.remove_path_rules("github.com/acme/mono").unwrap());
        assert!(r.decide(&user("octo")).paths.is_empty(), "epoch moved");
    }

    #[test]
    fn operators_need_a_grant_and_services_their_list() {
        let store = Arc::new(MemoryStore::default());
        put(&store, "github.com/acme/a", &["octo"]);
        let r = Resolver::new(store.clone(), Duration::from_secs(30));
        let mut ops = user("ops");
        ops.kind = Kind::Operator;
        assert!(r.decide(&ops).scope.is_empty());
        store
            .put_grant(&Grant {
                id: "bg-1".into(),
                operator: ops.key(),
                repos: vec![],
                reason: "INC-1".into(),
                granted_by: "lead".into(),
                expires_at: u64::MAX,
            })
            .unwrap();
        let d = r.decide(&ops);
        assert!(d.scope.allows("github.com/acme/a"));
        assert_eq!(d.break_glass.as_deref(), Some("bg-1"));
        let mut svc = user("ci");
        svc.kind = Kind::Service;
        svc.service_repos = vec!["github.com/acme/a".into()];
        assert_eq!(
            r.decide(&svc).scope,
            ReadScope::only(["github.com/acme/a".to_string()])
        );
    }
}
