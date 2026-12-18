//! Mirrored repository permissions (SEC-021, SEC-028) and break-glass grants (SEC-027).
//!
//! The code host is the source of truth. For each repository CERAG keeps its visibility and the logins
//! that may read it, as the host reports them (collaborators through teams and organisation base
//! permissions included). A repository with no mirrored entry is readable by nobody: the index fails
//! closed until the first synchronisation.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

/// Who may read a repository besides its listed readers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    /// Anyone: every authenticated identity of the tenant.
    Public,
    /// Every identity with a login on the repository's host (GitLab `internal`).
    Authenticated,
    /// Only the listed readers.
    Private,
}

impl Visibility {
    /// The stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::Authenticated => "authenticated",
            Visibility::Private => "private",
        }
    }

    /// Parses a stored name; anything unknown is private.
    pub fn parse(s: &str) -> Self {
        match s {
            "public" => Visibility::Public,
            "authenticated" => Visibility::Authenticated,
            _ => Visibility::Private,
        }
    }
}

/// One repository's mirrored permissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoAccess {
    /// Catalogue name (`github.com/acme/shop`).
    pub repo: String,
    /// Code host.
    pub host: String,
    /// Owner (organisation or group path).
    pub owner: String,
    /// Visibility.
    pub visibility: Visibility,
    /// Logins on `host` with read permission.
    pub readers: BTreeSet<String>,
    /// When the host was last read (Unix seconds).
    pub synced_at: u64,
}

impl RepoAccess {
    /// Whether an identity with these host logins may read it. `authenticated` is whether the caller
    /// is a user of the tenant at all (public repositories need nothing more).
    pub fn allows(&self, logins: &BTreeMap<String, String>) -> bool {
        match self.visibility {
            Visibility::Public => true,
            Visibility::Authenticated => logins.contains_key(&self.host),
            Visibility::Private => logins
                .get(&self.host)
                .is_some_and(|l| self.readers.contains(&l.to_ascii_lowercase())),
        }
    }
}

/// Lower-cases logins: hosts compare them case-insensitively.
pub fn normalise_readers<I: IntoIterator<Item = String>>(it: I) -> BTreeSet<String> {
    it.into_iter().map(|l| l.to_ascii_lowercase()).collect()
}

/// A time-limited operator grant to read repository content (SEC-027).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Grant ID.
    pub id: String,
    /// The operator's identity key (`issuer#subject`).
    pub operator: String,
    /// Repositories covered; empty means every repository of the tenant.
    pub repos: Vec<String>,
    /// Why (an incident or ticket reference).
    pub reason: String,
    /// Who approved it.
    pub granted_by: String,
    /// Expiry (Unix seconds).
    pub expires_at: u64,
}

/// Storage errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StoreError {}

/// Where mirrored permissions and grants live: Postgres on servers, memory in tests.
pub trait AuthzStore: Send + Sync {
    /// Replaces a repository's permissions. Bumps the epoch.
    fn put_access(&self, a: &RepoAccess) -> Result<(), StoreError>;
    /// A repository's permissions.
    fn access(&self, repo: &str) -> Result<Option<RepoAccess>, StoreError>;
    /// Removes a repository's permissions (it becomes unreadable). Bumps the epoch.
    fn remove_access(&self, repo: &str) -> Result<bool, StoreError>;
    /// Repositories mirrored for an owner on a host.
    fn repos_of_owner(&self, host: &str, owner: &str) -> Result<Vec<String>, StoreError>;
    /// Every mirrored repository.
    fn mirrored(&self) -> Result<Vec<String>, StoreError>;
    /// Repositories readable with these host logins.
    fn readable(&self, logins: &BTreeMap<String, String>) -> Result<BTreeSet<String>, StoreError>;
    /// A counter that changes whenever any permission changes.
    fn epoch(&self) -> Result<u64, StoreError>;
    /// Records a grant.
    fn put_grant(&self, g: &Grant) -> Result<(), StoreError>;
    /// Grants unexpired at `now`.
    fn grants(&self, now: u64) -> Result<Vec<Grant>, StoreError>;
    /// Ends a grant early.
    fn revoke_grant(&self, id: &str) -> Result<bool, StoreError>;
    /// Replaces a repository's path-level rules (SEC-025). Bumps the epoch.
    fn put_path_rules(&self, rules: &crate::paths::PathRules) -> Result<(), StoreError>;
    /// Every repository's path-level rules.
    fn path_rules(&self) -> Result<Vec<crate::paths::PathRules>, StoreError>;
    /// Removes a repository's path-level rules. Bumps the epoch.
    fn remove_path_rules(&self, repo: &str) -> Result<bool, StoreError>;
}

#[derive(Debug, Default)]
struct Mem {
    access: BTreeMap<String, RepoAccess>,
    grants: BTreeMap<String, Grant>,
    paths: BTreeMap<String, crate::paths::PathRules>,
    epoch: u64,
}

/// Permissions in memory.
#[derive(Debug, Default)]
pub struct MemoryStore(Mutex<Mem>);

impl MemoryStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Mem> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl AuthzStore for MemoryStore {
    fn put_access(&self, a: &RepoAccess) -> Result<(), StoreError> {
        let mut m = self.lock();
        let mut a = a.clone();
        a.readers = normalise_readers(a.readers);
        m.access.insert(a.repo.clone(), a);
        m.epoch += 1;
        Ok(())
    }
    fn access(&self, repo: &str) -> Result<Option<RepoAccess>, StoreError> {
        Ok(self.lock().access.get(repo).cloned())
    }
    fn remove_access(&self, repo: &str) -> Result<bool, StoreError> {
        let mut m = self.lock();
        let had = m.access.remove(repo).is_some();
        m.paths.remove(repo);
        m.epoch += 1;
        Ok(had)
    }
    fn repos_of_owner(&self, host: &str, owner: &str) -> Result<Vec<String>, StoreError> {
        Ok(self
            .lock()
            .access
            .values()
            .filter(|a| a.host == host && a.owner.eq_ignore_ascii_case(owner))
            .map(|a| a.repo.clone())
            .collect())
    }
    fn mirrored(&self) -> Result<Vec<String>, StoreError> {
        Ok(self.lock().access.keys().cloned().collect())
    }
    fn readable(&self, logins: &BTreeMap<String, String>) -> Result<BTreeSet<String>, StoreError> {
        Ok(self
            .lock()
            .access
            .values()
            .filter(|a| a.allows(logins))
            .map(|a| a.repo.clone())
            .collect())
    }
    fn epoch(&self) -> Result<u64, StoreError> {
        Ok(self.lock().epoch)
    }
    fn put_grant(&self, g: &Grant) -> Result<(), StoreError> {
        let mut m = self.lock();
        m.grants.insert(g.id.clone(), g.clone());
        m.epoch += 1;
        Ok(())
    }
    fn grants(&self, now: u64) -> Result<Vec<Grant>, StoreError> {
        Ok(self
            .lock()
            .grants
            .values()
            .filter(|g| g.expires_at > now)
            .cloned()
            .collect())
    }
    fn revoke_grant(&self, id: &str) -> Result<bool, StoreError> {
        let mut m = self.lock();
        let had = m.grants.remove(id).is_some();
        m.epoch += 1;
        Ok(had)
    }
    fn put_path_rules(&self, rules: &crate::paths::PathRules) -> Result<(), StoreError> {
        let rules = rules.clone().validated().map_err(|e| StoreError(e.0))?;
        let mut m = self.lock();
        m.paths.insert(rules.repo.clone(), rules);
        m.epoch += 1;
        Ok(())
    }
    fn path_rules(&self) -> Result<Vec<crate::paths::PathRules>, StoreError> {
        Ok(self.lock().paths.values().cloned().collect())
    }
    fn remove_path_rules(&self, repo: &str) -> Result<bool, StoreError> {
        let mut m = self.lock();
        let had = m.paths.remove(repo).is_some();
        m.epoch += 1;
        Ok(had)
    }
}

/// The contract every [`AuthzStore`] meets; run by each implementation's tests.
pub mod conformance {
    use super::*;

    fn access(repo: &str, vis: Visibility, readers: &[&str]) -> RepoAccess {
        let (host, rest) = repo.split_once('/').unwrap();
        let owner = rest.rsplit_once('/').unwrap().0;
        RepoAccess {
            repo: repo.into(),
            host: host.into(),
            owner: owner.into(),
            visibility: vis,
            readers: readers.iter().map(|s| s.to_string()).collect(),
            synced_at: 1,
        }
    }

    fn logins(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(h, l)| (h.to_string(), l.to_string()))
            .collect()
    }

    /// Visibility rules, case-insensitive logins, owners, epochs and grants.
    pub fn permissions_and_grants(s: &dyn AuthzStore) {
        let e0 = s.epoch().unwrap();
        s.put_access(&access(
            "github.com/acme/private",
            Visibility::Private,
            &["Octo", "dev"],
        ))
        .unwrap();
        s.put_access(&access("github.com/acme/open", Visibility::Public, &[]))
            .unwrap();
        s.put_access(&access(
            "gitlab.test/grp/sub/inner",
            Visibility::Authenticated,
            &[],
        ))
        .unwrap();
        s.put_access(&access("github.com/other/x", Visibility::Private, &["octo"]))
            .unwrap();
        assert!(s.epoch().unwrap() > e0, "writes move the epoch");
        let octo = s.readable(&logins(&[("github.com", "octo")])).unwrap();
        assert_eq!(
            octo.into_iter().collect::<Vec<_>>(),
            [
                "github.com/acme/open",
                "github.com/acme/private",
                "github.com/other/x"
            ]
        );
        let nobody = s.readable(&BTreeMap::new()).unwrap();
        assert_eq!(nobody.into_iter().collect::<Vec<_>>(), ["github.com/acme/open"]);
        let gl = s.readable(&logins(&[("gitlab.test", "anyone")])).unwrap();
        assert!(gl.contains("gitlab.test/grp/sub/inner") && !gl.contains("github.com/acme/private"));
        // The same login on another host reads nothing private.
        let wrong_host = s.readable(&logins(&[("gitlab.test", "octo")])).unwrap();
        assert!(!wrong_host.contains("github.com/acme/private"));
        let mut owned = s.repos_of_owner("github.com", "ACME").unwrap();
        owned.sort();
        assert_eq!(owned, ["github.com/acme/open", "github.com/acme/private"]);
        assert_eq!(
            s.repos_of_owner("gitlab.test", "grp/sub").unwrap(),
            ["gitlab.test/grp/sub/inner"]
        );
        // Revocation: replace the readers.
        let e1 = s.epoch().unwrap();
        s.put_access(&access("github.com/acme/private", Visibility::Private, &["dev"]))
            .unwrap();
        assert!(s.epoch().unwrap() > e1);
        assert!(
            !s.readable(&logins(&[("github.com", "octo")]))
                .unwrap()
                .contains("github.com/acme/private")
        );
        assert_eq!(
            s.access("github.com/acme/private").unwrap().unwrap().readers,
            ["dev".to_string()].into_iter().collect()
        );
        assert!(s.remove_access("github.com/other/x").unwrap());
        assert!(s.access("github.com/other/x").unwrap().is_none());
        assert!(!s.remove_access("github.com/other/x").unwrap());
        let mut all = s.mirrored().unwrap();
        all.sort();
        assert_eq!(all.len(), 3);
        // Grants.
        let g = Grant {
            id: "g1".into(),
            operator: "https://idp.test#ops".into(),
            repos: vec!["github.com/acme/private".into()],
            reason: "INC-42".into(),
            granted_by: "https://idp.test#lead".into(),
            expires_at: 2_000,
        };
        s.put_grant(&g).unwrap();
        assert_eq!(s.grants(1_000).unwrap(), std::slice::from_ref(&g));
        assert!(s.grants(2_000).unwrap().is_empty(), "expired");
        assert!(s.revoke_grant("g1").unwrap());
        assert!(s.grants(1_000).unwrap().is_empty());

        // Path-level rules (SEC-025): validated, replaced whole, removed with the repository.
        let e1 = s.epoch().unwrap();
        let rules = crate::paths::PathRules {
            repo: "github.com/acme/private".into(),
            rules: vec![crate::paths::PathRule {
                path: "secret/**".into(),
                readers: ["Octo".to_string()].into(),
            }],
            source: "rules.json".into(),
            synced_at: 5,
        };
        s.put_path_rules(&rules).unwrap();
        assert!(s.epoch().unwrap() > e1, "a rules change bumps the epoch");
        let stored = s.path_rules().unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].rules[0].path, "secret/");
        assert!(stored[0].rules[0].readers.contains("octo"));
        let bad = crate::paths::PathRules {
            rules: vec![crate::paths::PathRule {
                path: "a/*.py".into(),
                readers: ["octo".to_string()].into(),
            }],
            ..rules.clone()
        };
        assert!(s.put_path_rules(&bad).is_err(), "invalid rules are refused");
        assert_eq!(s.path_rules().unwrap(), stored, "and change nothing");
        assert!(s.remove_access("github.com/acme/private").unwrap());
        assert!(s.path_rules().unwrap().is_empty(), "rules go with the repository");
        s.put_path_rules(&rules).unwrap();
        assert!(s.remove_path_rules("github.com/acme/private").unwrap());
        assert!(!s.remove_path_rules("github.com/acme/private").unwrap());
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn memory_store() {
            super::permissions_and_grants(&super::MemoryStore::default());
        }
    }
}
