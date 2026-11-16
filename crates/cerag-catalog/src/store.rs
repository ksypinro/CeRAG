//! One catalogue interface over two backends: SQLite locally, Postgres on servers (BP-22).
//!
//! [`CatalogStore`] is what publishing, rollback, retention and the tools need from a catalogue. The
//! SQLite [`Catalog`] implements it here; `cerag-server` implements it over Postgres. Both pass the same
//! conformance suite ([`conformance`]).
//!
//! A [`Dump`] is a portable, logical copy of a catalogue: every generation, ref pointer, history entry,
//! observation and pin. It is the unit of backup and of restore into a fresh environment (INC-064).

use crate::catalog::{Catalog, CatalogError, RefMove, RefState};
use crate::generation::GenerationRecord;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type Result<T> = std::result::Result<T, CatalogError>;

/// What a catalogue offers, whatever stores it.
pub trait CatalogStore: Send + Sync {
    /// Where a ref points.
    fn resolve(&self, repo: &str, ref_name: &str) -> Result<Option<RefState>>;
    /// A generation by ID, checksum verified.
    fn generation(&self, id: &str) -> Result<Option<GenerationRecord>>;
    /// Generations of a repository, newest first.
    fn generations(&self, repo: &str) -> Result<Vec<GenerationRecord>>;
    /// Repositories with at least one generation, sorted.
    fn repos(&self) -> Result<Vec<String>>;
    /// Refs of a repository.
    fn refs(&self, repo: &str) -> Result<Vec<(String, RefState)>>;
    /// A ref's moves, oldest first.
    fn history(&self, repo: &str, ref_name: &str) -> Result<Vec<RefMove>>;
    /// Inserts a generation (idempotent) and moves a ref to it, in one transaction, if the ref is at
    /// version `expect` (`None`: the ref must not exist). A lost race is [`CatalogError::Conflict`].
    fn publish(&self, rec: &GenerationRecord, ref_name: &str, expect: Option<i64>) -> Result<RefState>;
    /// Points a ref at an existing generation of the same repository (compare-and-swap).
    fn move_ref(
        &self,
        repo: &str,
        ref_name: &str,
        to: &str,
        expect: Option<i64>,
        reason: &str,
    ) -> Result<RefState>;
    /// Moves a ref back to its previous generation, or to `to`: a pointer move (INC-061).
    fn rollback(&self, repo: &str, ref_name: &str, to: Option<&str>) -> Result<RefState>;
    /// Records that a ref was seen at a commit.
    fn observe(&self, repo: &str, ref_name: &str, commit: &str) -> Result<()>;
    /// Commits a ref was seen at, oldest first.
    fn observations(&self, repo: &str, ref_name: &str) -> Result<Vec<String>>;
    /// The commit a ref was last seen at.
    fn latest_observation(&self, repo: &str, ref_name: &str) -> Result<Option<String>> {
        Ok(self.observations(repo, ref_name)?.pop())
    }
    /// Removes a ref and its history; returns whether it existed.
    fn delete_ref(&self, repo: &str, ref_name: &str) -> Result<bool>;
    /// The commits a ref was observed at, with when (Unix seconds), oldest first (BP-25).
    fn observations_at(&self, repo: &str, ref_name: &str) -> Result<Vec<(String, u64)>>;
    /// Sets a repository setting: pause, canaries, quarantine, migrations (BP-25).
    fn put_meta(&self, repo: &str, key: &str, value: &str) -> Result<()>;
    /// A repository setting.
    fn meta(&self, repo: &str, key: &str) -> Result<Option<String>>;
    /// A repository's settings whose keys start with `prefix`, by key.
    fn metas(&self, repo: &str, prefix: &str) -> Result<Vec<(String, String)>>;
    /// Removes a repository setting; whether it existed.
    fn delete_meta(&self, repo: &str, key: &str) -> Result<bool>;
    /// Replaces a repository's package records from one source (BP-26, INC-040).
    fn put_packages(
        &self,
        repo: &str,
        source: crate::packages::Source,
        recs: &[crate::packages::PackageRecord],
    ) -> Result<()>;
    /// Every record of a package: all versions, repositories and sources.
    fn packages(&self, ecosystem: &str, name: &str) -> Result<Vec<crate::packages::PackageRecord>>;
    /// A repository's package records.
    fn repo_packages(&self, repo: &str) -> Result<Vec<crate::packages::PackageRecord>>;
    /// Deletes everything held for a repository (SEC-064); rows removed per table.
    fn purge_repo(&self, repo: &str) -> Result<std::collections::BTreeMap<String, u64>>;
    /// Stores a pull request or issue unless a newer version is stored; returns whether it was written.
    fn put_artefact(&self, a: &crate::artefact::Artefact) -> Result<bool>;
    /// One pull request or issue.
    fn artefact(
        &self,
        repo: &str,
        kind: crate::artefact::ArtefactKind,
        number: u64,
    ) -> Result<Option<crate::artefact::Artefact>>;
    /// Pull requests and issues matching a query, best first.
    fn search_artefacts(
        &self,
        repo: &str,
        q: &crate::artefact::ArtefactQuery,
    ) -> Result<Vec<(crate::artefact::Artefact, f64)>>;
    /// Keeps a generation from garbage collection.
    fn pin(&self, generation: &str, reason: &str) -> Result<()>;
    /// Removes a pin.
    fn unpin(&self, generation: &str) -> Result<()>;
    /// Generations to keep: every ref's current one, the last `keep` of each ref's history, and pins.
    fn retained(&self, keep: usize) -> Result<BTreeSet<String>>;
    /// Deletes generations not in `keep`, with their history; returns the deleted IDs.
    fn forget_except(&self, keep: &BTreeSet<String>) -> Result<Vec<String>>;
    /// A logical copy of everything.
    fn export(&self) -> Result<Dump>;
    /// Loads a copy into an empty catalogue.
    fn import(&self, dump: &Dump) -> Result<()>;
}

/// A ref pointer in a dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpRef {
    /// Repository.
    pub repo: String,
    /// Ref.
    pub ref_name: String,
    /// Generation.
    pub generation: String,
    /// Compare-and-swap version.
    pub version: i64,
}

/// A history entry in a dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpMove {
    /// Repository.
    pub repo: String,
    /// Ref.
    pub ref_name: String,
    /// Previous generation.
    pub from: Option<String>,
    /// New generation.
    pub to: String,
    /// `publish`, `rollback`, `move`.
    pub reason: String,
    /// Seconds since the epoch.
    pub at: u64,
}

/// An observation in a dump.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DumpObservation {
    /// Repository.
    pub repo: String,
    /// Ref.
    pub ref_name: String,
    /// Commit.
    pub commit: String,
    /// Seconds since the epoch.
    pub at: u64,
}

/// A logical copy of a catalogue, in a stable order (INC-064).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dump {
    /// Format version.
    pub version: u32,
    /// Generations, by ID.
    pub generations: Vec<GenerationRecord>,
    /// Ref pointers, by repository and ref.
    pub refs: Vec<DumpRef>,
    /// History, in order.
    pub history: Vec<DumpMove>,
    /// Observations, in order.
    pub observations: Vec<DumpObservation>,
    /// Pins: (generation, reason).
    pub pins: Vec<(String, String)>,
}

/// The dump format version.
pub const DUMP_VERSION: u32 = 1;

impl Dump {
    /// Checks that the dump is self-consistent: every generation passes its checksum, and every ref,
    /// history entry and pin names a generation in the dump.
    pub fn verify(&self) -> Result<()> {
        if self.version != DUMP_VERSION {
            return Err(CatalogError::Corrupt(format!(
                "dump version {} is not {DUMP_VERSION}",
                self.version
            )));
        }
        let ids: BTreeSet<&str> = self.generations.iter().map(|g| g.id.as_str()).collect();
        for g in &self.generations {
            if !g.verify() {
                return Err(CatalogError::Corrupt(format!(
                    "generation {} fails its checksum",
                    g.id
                )));
            }
        }
        let missing = self
            .refs
            .iter()
            .map(|r| r.generation.as_str())
            .chain(self.history.iter().map(|h| h.to.as_str()))
            .chain(self.pins.iter().map(|p| p.0.as_str()))
            .find(|g| !ids.contains(g));
        match missing {
            Some(g) => Err(CatalogError::Corrupt(format!(
                "the dump refers to generation {g}, which it lacks"
            ))),
            None => Ok(()),
        }
    }
}

/// Resolves a lost publish race: when the ref now points at `generation` anyway, another writer
/// published the same content first (generation IDs are content hashes), so the work is done.
/// Returns the state and whether it was adopted.
pub fn adopt_if_same(
    store: &dyn CatalogStore,
    result: Result<RefState>,
    repo: &str,
    ref_name: &str,
    generation: &str,
) -> Result<(RefState, bool)> {
    match result {
        Ok(s) => Ok((s, false)),
        Err(conflict @ CatalogError::Conflict { .. }) => match store.resolve(repo, ref_name)? {
            Some(s) if s.generation == generation => Ok((s, true)),
            _ => Err(conflict),
        },
        Err(e) => Err(e),
    }
}

/// What a scoped rollback moved: (repository, ref, from, to).
pub type Moved = Vec<(String, String, String, String)>;

/// Rolls back every ref whose current generation was built by `extractor`, in `repos` (all when
/// empty), to the most recent earlier generation in its history built by another extractor
/// (INC-061: rollback by extractor or model version, by repository or tenant).
pub fn rollback_extractor(store: &dyn CatalogStore, repos: &[String], extractor: &str) -> Result<Moved> {
    let all = store.repos()?;
    let scope: Vec<&String> = if repos.is_empty() {
        all.iter().collect()
    } else {
        all.iter().filter(|r| repos.contains(r)).collect()
    };
    let mut moved = Vec::new();
    for repo in scope {
        for (name, state) in store.refs(repo)? {
            let Some(cur) = store.generation(&state.generation)? else {
                continue;
            };
            if cur.extractor_set != extractor {
                continue;
            }
            // The newest earlier generation of this ref built by another extractor.
            let mut target = None;
            for m in store.history(repo, &name)?.iter().rev() {
                if let Some(g) = store.generation(&m.to)?
                    && g.extractor_set != extractor
                {
                    target = Some(g.id);
                    break;
                }
            }
            if let Some(to) = target {
                store.move_ref(repo, &name, &to, Some(state.version), "rollback")?;
                moved.push((repo.clone(), name, cur.id, to));
            }
        }
    }
    Ok(moved)
}

impl CatalogStore for Catalog {
    fn resolve(&self, repo: &str, ref_name: &str) -> Result<Option<RefState>> {
        Catalog::resolve(self, repo, ref_name)
    }
    fn generation(&self, id: &str) -> Result<Option<GenerationRecord>> {
        Catalog::generation(self, id)
    }
    fn generations(&self, repo: &str) -> Result<Vec<GenerationRecord>> {
        Catalog::generations(self, repo)
    }
    fn repos(&self) -> Result<Vec<String>> {
        Catalog::repos(self)
    }
    fn refs(&self, repo: &str) -> Result<Vec<(String, RefState)>> {
        Catalog::refs(self, repo)
    }
    fn history(&self, repo: &str, ref_name: &str) -> Result<Vec<RefMove>> {
        Catalog::history(self, repo, ref_name)
    }
    fn publish(&self, rec: &GenerationRecord, ref_name: &str, expect: Option<i64>) -> Result<RefState> {
        Catalog::publish(self, rec, ref_name, expect)
    }
    fn move_ref(
        &self,
        repo: &str,
        ref_name: &str,
        to: &str,
        expect: Option<i64>,
        reason: &str,
    ) -> Result<RefState> {
        Catalog::move_ref(self, repo, ref_name, to, expect, reason)
    }
    fn rollback(&self, repo: &str, ref_name: &str, to: Option<&str>) -> Result<RefState> {
        Catalog::rollback(self, repo, ref_name, to)
    }
    fn observe(&self, repo: &str, ref_name: &str, commit: &str) -> Result<()> {
        Catalog::observe(self, repo, ref_name, commit)
    }

    fn latest_observation(&self, repo: &str, ref_name: &str) -> Result<Option<String>> {
        Catalog::latest_observation(self, repo, ref_name)
    }

    fn purge_repo(&self, repo: &str) -> Result<std::collections::BTreeMap<String, u64>> {
        Catalog::purge_repo(self, repo)
    }
    fn observations_at(&self, repo: &str, ref_name: &str) -> Result<Vec<(String, u64)>> {
        Catalog::observations_at(self, repo, ref_name)
    }
    fn put_meta(&self, repo: &str, key: &str, value: &str) -> Result<()> {
        Catalog::put_meta(self, repo, key, value)
    }
    fn meta(&self, repo: &str, key: &str) -> Result<Option<String>> {
        Catalog::meta(self, repo, key)
    }
    fn metas(&self, repo: &str, prefix: &str) -> Result<Vec<(String, String)>> {
        Catalog::metas(self, repo, prefix)
    }
    fn delete_meta(&self, repo: &str, key: &str) -> Result<bool> {
        Catalog::delete_meta(self, repo, key)
    }
    fn put_packages(
        &self,
        repo: &str,
        source: crate::packages::Source,
        recs: &[crate::packages::PackageRecord],
    ) -> Result<()> {
        Catalog::put_packages(self, repo, source, recs)
    }
    fn packages(&self, ecosystem: &str, name: &str) -> Result<Vec<crate::packages::PackageRecord>> {
        Catalog::packages(self, ecosystem, name)
    }
    fn repo_packages(&self, repo: &str) -> Result<Vec<crate::packages::PackageRecord>> {
        Catalog::repo_packages(self, repo)
    }
    fn delete_ref(&self, repo: &str, ref_name: &str) -> Result<bool> {
        Catalog::delete_ref(self, repo, ref_name)
    }

    fn put_artefact(&self, a: &crate::artefact::Artefact) -> Result<bool> {
        Catalog::put_artefact(self, a)
    }

    fn artefact(
        &self,
        repo: &str,
        kind: crate::artefact::ArtefactKind,
        number: u64,
    ) -> Result<Option<crate::artefact::Artefact>> {
        Catalog::artefact(self, repo, kind, number)
    }

    fn search_artefacts(
        &self,
        repo: &str,
        q: &crate::artefact::ArtefactQuery,
    ) -> Result<Vec<(crate::artefact::Artefact, f64)>> {
        Catalog::search_artefacts(self, repo, q)
    }
    fn observations(&self, repo: &str, ref_name: &str) -> Result<Vec<String>> {
        Catalog::observations(self, repo, ref_name)
    }
    fn pin(&self, generation: &str, reason: &str) -> Result<()> {
        Catalog::pin(self, generation, reason)
    }
    fn unpin(&self, generation: &str) -> Result<()> {
        Catalog::unpin(self, generation)
    }
    fn retained(&self, keep: usize) -> Result<BTreeSet<String>> {
        Catalog::retained(self, keep)
    }
    fn forget_except(&self, keep: &BTreeSet<String>) -> Result<Vec<String>> {
        Catalog::forget_except(self, keep)
    }
    fn export(&self) -> Result<Dump> {
        Catalog::export(self)
    }
    fn import(&self, dump: &Dump) -> Result<()> {
        Catalog::import(self, dump)
    }
}

/// The conformance suite every backend passes (BP-22). Each function panics on a failure; backends
/// call them from their tests with a fresh, empty catalogue.
pub mod conformance {
    use super::*;
    use crate::generation::{GenerationKind, NewGeneration, Stats};
    use std::collections::BTreeMap;

    /// A generation record for tests.
    pub fn record(repo: &str, commit: &str, extractor: &str, n: u64) -> GenerationRecord {
        GenerationRecord::new(NewGeneration {
            repo: repo.into(),
            commit: commit.into(),
            parent: None,
            kind: GenerationKind::Base,
            root_manifest: cerag_cas::SegmentKey::of_content(
                "conformance",
                format!("{repo}/{commit}/{n}").as_bytes(),
            ),
            layers: BTreeMap::new(),
            extractor_set: extractor.into(),
            config_hash: "c".into(),
            model_versions: BTreeMap::new(),
            stats: Stats {
                files: n,
                ..Stats::default()
            },
            created_at_unix: 1_700_000_000 + n,
        })
    }

    fn artefact(repo: &str, number: u64, title: &str, body: &str, updated: u64) -> crate::artefact::Artefact {
        use crate::artefact::{Artefact, ArtefactKind, Entry};
        Artefact {
            repo: repo.into(),
            kind: ArtefactKind::Issue,
            number,
            title: title.into(),
            state: "open".into(),
            author: "a".into(),
            association: "none".into(),
            labels: vec!["bug".into()],
            links: Vec::new(),
            branches: None,
            changed_files: Vec::new(),
            entries: vec![Entry {
                id: "body".into(),
                entry: "body".into(),
                author: "a".into(),
                association: "none".into(),
                trust: cerag_core::trust::TrustClass::External,
                text: format!("{title}\n\n{body}"),
                truncated_from: None,
                state: None,
                path: None,
                line: None,
                commit: None,
                at: 0,
            }],
            updated_at: updated,
        }
    }

    /// Timed observations and repository settings (BP-25); purging a repository removes its settings.
    pub fn observations_and_settings(s: &dyn CatalogStore) {
        s.observe("m", "HEAD", "c1").unwrap();
        s.observe("m", "HEAD", "c2").unwrap();
        let obs = s.observations_at("m", "HEAD").unwrap();
        assert_eq!(
            obs.iter().map(|(c, _)| c.as_str()).collect::<Vec<_>>(),
            ["c1", "c2"]
        );
        assert!(obs.iter().all(|(_, at)| *at > 1_600_000_000));
        assert!(s.meta("m", "paused").unwrap().is_none());
        s.put_meta("m", "paused", "maintenance").unwrap();
        s.put_meta("m", "paused", "INC-9").unwrap();
        s.put_meta("m", "canary:login", "{}").unwrap();
        s.put_meta("m", "canary:search", "{\"q\":1}").unwrap();
        s.put_meta("other", "canary:x", "{}").unwrap();
        assert_eq!(s.meta("m", "paused").unwrap().as_deref(), Some("INC-9"));
        let canaries = s.metas("m", "canary:").unwrap();
        assert_eq!(
            canaries.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(),
            ["canary:login", "canary:search"]
        );
        assert_eq!(canaries[1].1, "{\"q\":1}");
        // Prefixes are literal: no pattern characters.
        s.put_meta("m", "a_b", "1").unwrap();
        s.put_meta("m", "axb", "1").unwrap();
        assert_eq!(s.metas("m", "a_").unwrap().len(), 1);
        assert!(s.delete_meta("m", "paused").unwrap());
        assert!(!s.delete_meta("m", "paused").unwrap());
        s.purge_repo("m").unwrap();
        assert!(s.metas("m", "").unwrap().is_empty());
        assert_eq!(s.metas("other", "").unwrap().len(), 1);
    }

    /// The package catalogue (BP-26): records replace per repository and source, look up by
    /// ecosystem and name, and go with the repository when it is purged.
    pub fn package_catalogue(s: &dyn CatalogStore) {
        use crate::packages::{PackageRecord, Source};
        let r = |repo: &str, name: &str, version: &str, source: Source| PackageRecord {
            ecosystem: "npm".into(),
            name: name.into(),
            version: version.into(),
            repo: repo.into(),
            commit: format!("{repo}-{version}"),
            generation: (source == Source::Manifest).then(|| format!("g-{repo}")),
            root: "ui".into(),
            source,
        };
        s.put_packages(
            "lib",
            Source::Manifest,
            &[
                r("lib", "@acme/ui", "3.1.0", Source::Manifest),
                r("lib", "left-pad", "1.0.0", Source::Manifest),
            ],
        )
        .unwrap();
        s.put_packages(
            "lib",
            Source::Tag,
            &[
                r("lib", "@acme/ui", "3.0.0", Source::Tag),
                r("lib", "@acme/ui", "2.9.0", Source::Tag),
            ],
        )
        .unwrap();
        s.put_packages(
            "fork",
            Source::Manifest,
            &[r("fork", "@acme/ui", "3.1.0", Source::Manifest)],
        )
        .unwrap();
        let mut got = s.packages("npm", "@acme/ui").unwrap();
        got.sort_by(|a, b| (&a.repo, &a.version).cmp(&(&b.repo, &b.version)));
        assert_eq!(
            got.iter()
                .map(|p| (p.repo.as_str(), p.version.as_str()))
                .collect::<Vec<_>>(),
            [
                ("fork", "3.1.0"),
                ("lib", "2.9.0"),
                ("lib", "3.0.0"),
                ("lib", "3.1.0")
            ]
        );
        let m = got
            .iter()
            .find(|p| p.repo == "lib" && p.version == "3.1.0")
            .unwrap();
        assert_eq!(m, &r("lib", "@acme/ui", "3.1.0", Source::Manifest));
        assert!(s.packages("cargo", "@acme/ui").unwrap().is_empty());
        // Replacing one source leaves the others.
        s.put_packages("lib", Source::Tag, &[r("lib", "@acme/ui", "3.0.0", Source::Tag)])
            .unwrap();
        assert_eq!(s.packages("npm", "@acme/ui").unwrap().len(), 3);
        assert_eq!(s.repo_packages("lib").unwrap().len(), 3);
        s.purge_repo("lib").unwrap();
        assert!(s.repo_packages("lib").unwrap().is_empty());
        assert_eq!(s.packages("npm", "@acme/ui").unwrap().len(), 1);
    }

    /// Purging one repository removes its refs, history, observations, generations, pins and
    /// artefacts, and nothing of another repository (SEC-064).
    pub fn purge_repository(s: &dyn CatalogStore) {
        use crate::artefact::ArtefactQuery;
        for repo in ["gone", "kept"] {
            let g1 = record(repo, "c1", "x", 1);
            let g2 = record(repo, "c2", "x", 2);
            s.publish(&g1, "HEAD", None).unwrap();
            let st = s.resolve(repo, "HEAD").unwrap().unwrap();
            s.publish(&g2, "HEAD", Some(st.version)).unwrap();
            s.publish(&g1, "pull/3", None).unwrap();
            s.observe(repo, "HEAD", "c2").unwrap();
            s.pin(&g1.id, "release").unwrap();
            s.put_artefact(&artefact(repo, 1, "Checkout fails", "details", 10))
                .unwrap();
        }
        let removed = s.purge_repo("gone").unwrap();
        assert_eq!(removed.get("generations"), Some(&2), "{removed:?}");
        assert_eq!(removed.get("refs"), Some(&2), "{removed:?}");
        assert_eq!(removed.get("artefacts"), Some(&1), "{removed:?}");
        assert!(removed.get("observations").is_some_and(|n| *n >= 1));
        assert!(s.resolve("gone", "HEAD").unwrap().is_none());
        assert!(s.generations("gone").unwrap().is_empty());
        assert!(s.history("gone", "HEAD").unwrap().is_empty());
        assert!(s.latest_observation("gone", "HEAD").unwrap().is_none());
        let q = ArtefactQuery {
            text: "checkout".into(),
            limit: 10,
            ..Default::default()
        };
        assert!(s.search_artefacts("gone", &q).unwrap().is_empty());
        assert!(!s.repos().unwrap().contains(&"gone".to_string()));
        // The other repository is untouched.
        assert_eq!(s.generations("kept").unwrap().len(), 2);
        assert!(s.resolve("kept", "pull/3").unwrap().is_some());
        assert_eq!(s.search_artefacts("kept", &q).unwrap().len(), 1);
        assert!(s.purge_repo("gone").unwrap().values().all(|n| *n == 0));
    }

    /// Ref deletion with its history; latest observations; artefacts: upsert keeping the newest,
    /// lookup, search with filters, and operators in user text kept inert (BP-23).
    pub fn refs_observations_and_artefacts(s: &dyn CatalogStore) {
        use crate::artefact::{ArtefactKind, ArtefactQuery};
        let g = record("r", "c1", "x", 1);
        s.publish(&g, "pull/7", None).unwrap();
        assert!(s.delete_ref("r", "pull/7").unwrap());
        assert!(!s.delete_ref("r", "pull/7").unwrap());
        assert_eq!(s.resolve("r", "pull/7").unwrap(), None);
        assert!(s.history("r", "pull/7").unwrap().is_empty());
        assert!(
            !s.retained(5).unwrap().contains(&g.id),
            "collectable once its ref is gone"
        );
        s.observe("r", "HEAD", "a").unwrap();
        s.observe("r", "HEAD", "b").unwrap();
        assert_eq!(s.latest_observation("r", "HEAD").unwrap().as_deref(), Some("b"));
        assert_eq!(s.latest_observation("r", "other").unwrap(), None);

        assert!(
            s.put_artefact(&artefact("r", 3, "Checkout times out", "on slow networks", 100))
                .unwrap()
        );
        assert!(
            s.put_artefact(&artefact("r", 4, "Login page typo", "fix the label", 200))
                .unwrap()
        );
        assert!(
            s.put_artefact(&artefact("other", 3, "Checkout elsewhere", "", 300))
                .unwrap()
        );
        // An older version cannot replace a newer one; the same version can.
        assert!(!s.put_artefact(&artefact("r", 3, "stale", "", 50)).unwrap());
        assert!(
            s.put_artefact(&artefact("r", 3, "Checkout times out", "on slow networks", 100))
                .unwrap()
        );
        let a = s.artefact("r", ArtefactKind::Issue, 3).unwrap().unwrap();
        assert_eq!(a.title, "Checkout times out");
        assert!(s.artefact("r", ArtefactKind::PullRequest, 3).unwrap().is_none());
        let q = |text: &str| ArtefactQuery {
            text: text.into(),
            limit: 10,
            ..Default::default()
        };
        let hits = s.search_artefacts("r", &q("checkout networks")).unwrap();
        assert_eq!(
            hits.iter().map(|h| h.0.number).collect::<Vec<_>>(),
            [3],
            "scoped to the repository"
        );
        assert!(
            s.search_artefacts("r", &q("checkout OR login"))
                .unwrap()
                .is_empty(),
            "words are ANDed"
        );
        assert!(s.search_artefacts("r", &q("\"unbalanced (")).is_ok());
        let recent = s.search_artefacts("r", &q("")).unwrap();
        assert_eq!(
            recent.iter().map(|h| h.0.number).collect::<Vec<_>>(),
            [4, 3],
            "newest first"
        );
        let mut filtered = q("");
        filtered.label = Some("feature".into());
        assert!(s.search_artefacts("r", &filtered).unwrap().is_empty());
    }

    /// Publish, resolve, compare-and-swap conflicts, idempotence, history.
    pub fn publish_and_resolve(s: &dyn CatalogStore) {
        let g1 = record("r", "c1", "x1", 1);
        let g2 = record("r", "c2", "x1", 2);
        assert_eq!(s.resolve("r", "HEAD").unwrap(), None);
        let a = s.publish(&g1, "HEAD", None).unwrap();
        assert_eq!((a.generation.as_str(), a.version), (g1.id.as_str(), 1));
        // A stale expectation loses.
        assert!(matches!(
            s.publish(&g2, "HEAD", None),
            Err(CatalogError::Conflict { .. })
        ));
        let b = s.publish(&g2, "HEAD", Some(1)).unwrap();
        assert_eq!(b.version, 2);
        // Publishing the generation the ref already has is not a move.
        assert_eq!(s.publish(&g2, "HEAD", Some(2)).unwrap().version, 2);
        assert_eq!(s.generation(&g1.id).unwrap().unwrap(), g1);
        assert_eq!(s.generations("r").unwrap().len(), 2);
        assert_eq!(s.repos().unwrap(), ["r"]);
        assert_eq!(s.refs("r").unwrap()[0].0, "HEAD");
        let h = s.history("r", "HEAD").unwrap();
        assert_eq!(
            h.iter()
                .map(|m| (m.from.clone(), m.to.clone()))
                .collect::<Vec<_>>(),
            [(None, g1.id.clone()), (Some(g1.id.clone()), g2.id.clone())]
        );
        // A generation of another repository cannot be pointed at.
        let other = record("q", "c9", "x1", 9);
        s.publish(&other, "HEAD", None).unwrap();
        assert!(matches!(
            s.move_ref("r", "HEAD", &other.id, Some(2), "move"),
            Err(CatalogError::NotFound(_))
        ));
    }

    /// Rollback is a pointer move, to the previous generation or a named one, and by extractor.
    pub fn rollback(s: &dyn CatalogStore) {
        let g1 = record("r", "c1", "x1", 1);
        let g2 = record("r", "c2", "x2", 2);
        s.publish(&g1, "main", None).unwrap();
        s.publish(&g2, "main", Some(1)).unwrap();
        let back = s.rollback("r", "main", None).unwrap();
        assert_eq!(back.generation, g1.id);
        let fwd = s.rollback("r", "main", Some(&g2.id)).unwrap();
        assert_eq!(fwd.generation, g2.id);
        assert_eq!(s.history("r", "main").unwrap().last().unwrap().reason, "rollback");
        // Every ref built by extractor x2 goes back to its last generation by another extractor.
        let moved = rollback_extractor(s, &[], "x2").unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(s.resolve("r", "main").unwrap().unwrap().generation, g1.id);
        assert!(rollback_extractor(s, &[], "x2").unwrap().is_empty());
    }

    /// Retention keeps current, recent and pinned generations and forgets the rest.
    pub fn retention(s: &dyn CatalogStore) {
        let gens: Vec<GenerationRecord> = (1..=5).map(|i| record("r", &format!("c{i}"), "x", i)).collect();
        let mut v = None;
        for g in &gens {
            v = Some(s.publish(g, "HEAD", v).unwrap().version);
        }
        s.pin(&gens[0].id, "attestation").unwrap();
        let keep = s.retained(2).unwrap();
        let want: BTreeSet<String> = [&gens[0].id, &gens[3].id, &gens[4].id]
            .into_iter()
            .cloned()
            .collect();
        assert_eq!(keep, want);
        let gone = s.forget_except(&keep).unwrap();
        assert_eq!(gone.len(), 2);
        assert!(s.generation(&gens[1].id).unwrap().is_none());
        assert!(s.generation(&gens[0].id).unwrap().is_some());
        s.unpin(&gens[0].id).unwrap();
        assert!(!s.retained(2).unwrap().contains(&gens[0].id));
        s.observe("r", "HEAD", "c5").unwrap();
        assert_eq!(s.observations("r", "HEAD").unwrap(), ["c5"]);
    }

    /// Concurrent publishers: exactly one wins each round, the others see a conflict and retry from the
    /// new head; every publish lands once.
    pub fn concurrent_publish(s: &(dyn CatalogStore + 'static), writers: usize, rounds: usize) {
        std::thread::scope(|sc| {
            for w in 0..writers {
                sc.spawn(move || {
                    for i in 0..rounds {
                        let g = record("c", &format!("w{w}-{i}"), "x", (w * 1000 + i) as u64);
                        loop {
                            let expect = s.resolve("c", "HEAD").unwrap().map(|r| r.version);
                            match s.publish(&g, "HEAD", expect) {
                                Ok(_) => break,
                                Err(CatalogError::Conflict { .. }) => continue,
                                Err(e) => panic!("{e}"),
                            }
                        }
                    }
                });
            }
        });
        let h = s.history("c", "HEAD").unwrap();
        assert_eq!(h.len(), writers * rounds, "every publish moved the ref once");
        assert_eq!(
            s.resolve("c", "HEAD").unwrap().unwrap().version,
            (writers * rounds) as i64
        );
        // The history is a chain: each move starts where the previous one ended.
        for w in h.windows(2) {
            assert_eq!(w[1].from.as_deref(), Some(w[0].to.as_str()));
        }
    }

    /// Export and import round-trip into an empty catalogue.
    pub fn backup_and_restore(src: &dyn CatalogStore, dst: &dyn CatalogStore) {
        let g1 = record("r", "c1", "x", 1);
        let g2 = record("r", "c2", "x", 2);
        src.publish(&g1, "HEAD", None).unwrap();
        src.publish(&g2, "HEAD", Some(1)).unwrap();
        src.observe("r", "HEAD", "c2").unwrap();
        src.pin(&g1.id, "pr 42").unwrap();
        let dump = src.export().unwrap();
        dump.verify().unwrap();
        dst.import(&dump).unwrap();
        assert_eq!(dst.export().unwrap(), dump);
        assert_eq!(
            dst.resolve("r", "HEAD").unwrap(),
            src.resolve("r", "HEAD").unwrap()
        );
        assert_eq!(dst.history("r", "HEAD").unwrap().len(), 2);
        // A restored catalogue keeps working: the next publish continues the version sequence.
        let g3 = record("r", "c3", "x", 3);
        assert_eq!(dst.publish(&g3, "HEAD", Some(2)).unwrap().version, 3);
        // Importing twice is refused.
        assert!(dst.import(&dump).is_err());
    }
}
