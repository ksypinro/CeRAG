//! The package catalogue (BP-26: INC-040 to INC-042, GRA-074).
//!
//! Maps package coordinates (ecosystem, name, version) to the repository and commit that produced them.
//! Three sources feed it:
//! - **manifests**: the projects a generation's manifests declare (`Cargo.toml`, `package.json`,
//!   `pyproject.toml`, `go.mod`, …), at the generation's commit;
//! - **release tags**: `v1.2.3` for a repository's single package or its root Go module, `sub/v1.2.3`
//!   for a nested Go module, and `name@1.2.3`, `name-v1.2.3` or `name/v1.2.3` for a named package;
//! - **registry metadata**: entries an operator imports (a registry's own record of which repository and
//!   commit or tag a version was built from).
//!
//! **Version skew (INC-042).** A consumer asks for version X. The generation of X's commit is used when it
//! is indexed; otherwise the nearest indexed version is used and the difference is reported.

use crate::store::CatalogStore;
use crate::{CatalogError, GenerationRecord};
use cerag_projects::Family;
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;

type Result<T> = std::result::Result<T, CatalogError>;

/// Where a record comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// A manifest in an indexed generation.
    Manifest,
    /// A release tag.
    Tag,
    /// Registry metadata.
    Registry,
}

impl Source {
    /// Stored name.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Manifest => "manifest",
            Source::Tag => "tag",
            Source::Registry => "registry",
        }
    }

    /// From the stored name.
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "manifest" => Source::Manifest,
            "tag" => Source::Tag,
            "registry" => Source::Registry,
            _ => return None,
        })
    }
}

/// One package version and where it was built.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRecord {
    /// `cargo`, `npm`, `pypi`, `gomod`, `maven`, `nuget`, `conan`.
    pub ecosystem: String,
    /// Name as the ecosystem writes it (normalised: see [`normalise_name`]).
    pub name: String,
    /// Version; `.` when the manifest declares none (Go modules take theirs from tags).
    pub version: String,
    /// Catalogue repository.
    pub repo: String,
    /// The commit that produced it.
    pub commit: String,
    /// The generation indexed at that commit, when known.
    pub generation: Option<String>,
    /// The package's root directory in the repository (empty for the root).
    pub root: String,
    /// Source.
    pub source: Source,
}

/// The ecosystem a project family publishes to.
pub fn ecosystem_of(family: Family) -> Option<&'static str> {
    Some(match family {
        Family::Js => "npm",
        Family::Python => "pypi",
        Family::Go => "gomod",
        Family::Rust => "cargo",
        Family::Jvm => "maven",
        Family::Dotnet => "nuget",
        Family::Native => "conan",
        _ => return None,
    })
}

/// Names compare as their ecosystem does: PyPI folds case and treats `-`, `_` and `.` alike; Cargo
/// treats `-` and `_` alike; npm, Go, Maven and NuGet names are kept (NuGet folds case).
pub fn normalise_name(ecosystem: &str, name: &str) -> String {
    match ecosystem {
        "pypi" => name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c == '_' || c == '.' { '-' } else { c })
            .collect(),
        "cargo" => name.replace('-', "_"),
        "nuget" => name.to_ascii_lowercase(),
        _ => name.to_string(),
    }
}

/// A version, compared numerically component by component; a pre-release sorts before its release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// Numeric components (`1.2.3` → `[1, 2, 3]`).
    pub parts: Vec<u64>,
    /// Pre-release or build suffix (`-rc.1`), empty for a release.
    pub pre: String,
}

impl Version {
    /// Parses `v1.2.3`, `1.2`, `1.2.3-rc.1`; `None` when it does not start with a number.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim().trim_start_matches(['v', 'V', '=', '^', '~']);
        let (core, pre) = match s.find(['-', '+']) {
            Some(i) => (&s[..i], s[i..].to_string()),
            None => (s, String::new()),
        };
        let mut parts = Vec::new();
        for p in core.split('.') {
            parts.push(p.parse().ok()?);
        }
        if parts.is_empty() {
            return None;
        }
        while parts.len() > 1 && parts.last() == Some(&0) {
            parts.pop();
        }
        Some(Self { parts, pre })
    }

    fn part(&self, i: usize) -> u64 {
        self.parts.get(i).copied().unwrap_or(0)
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let n = self.parts.len().max(other.parts.len());
        for i in 0..n {
            match self.part(i).cmp(&other.part(i)) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        }
    }
}

/// How far `b` is from `a`: the first differing component weighs most, so a version in the same major
/// line is nearer than one in another, whatever the minor numbers.
fn distance(a: &Version, b: &Version) -> (usize, u64, bool) {
    let n = a.parts.len().max(b.parts.len()).max(3);
    for i in 0..n {
        let (x, y) = (a.part(i), b.part(i));
        if x != y {
            // Prefer an older version at equal distance: its API is what the consumer may rely on.
            return (n - i, x.abs_diff(y), y > x);
        }
    }
    (0, 0, a.pre != b.pre)
}

/// The packages a generation's manifests declare.
pub fn from_generation<S: cerag_cas::SegmentStore>(
    store: &S,
    rec: &GenerationRecord,
) -> std::result::Result<Vec<PackageRecord>, crate::IndexError> {
    let Some(table) = crate::graph::load(store, rec)? else {
        return Ok(Vec::new());
    };
    let mut out: Vec<PackageRecord> = Vec::new();
    for p in &table.projects.projects {
        if !matches!(p.kind.as_str(), "package" | "module") || p.name.is_empty() {
            continue;
        }
        let Some(eco) = ecosystem_of(p.family) else {
            continue;
        };
        let r = PackageRecord {
            ecosystem: eco.into(),
            name: normalise_name(eco, &p.name),
            version: p.version.clone().unwrap_or_else(|| ".".into()),
            repo: rec.repo.clone(),
            commit: rec.commit.clone(),
            generation: Some(rec.id.clone()),
            root: p.root.clone(),
            source: Source::Manifest,
        };
        if !out
            .iter()
            .any(|o| o.ecosystem == r.ecosystem && o.name == r.name && o.version == r.version)
        {
            out.push(r);
        }
    }
    out.sort_by(|a, b| (&a.ecosystem, &a.name, &a.version).cmp(&(&b.ecosystem, &b.name, &b.version)));
    Ok(out)
}

/// Packages named by release tags. `refs` are the repository's refs with their (peeled) commits;
/// `produced` are the packages its default branch declares, which name the tags' packages.
pub fn from_tags(repo: &str, refs: &[(String, String)], produced: &[PackageRecord]) -> Vec<PackageRecord> {
    let mut out: Vec<PackageRecord> = Vec::new();
    let single = {
        let mut names: Vec<(&str, &str)> = produced
            .iter()
            .map(|p| (p.ecosystem.as_str(), p.name.as_str()))
            .collect();
        names.dedup();
        (names.len() == 1).then(|| produced[0].clone())
    };
    for (name, commit) in refs {
        let Some(tag) = name.strip_prefix("refs/tags/") else {
            continue;
        };
        let mut push = |p: &PackageRecord, version: &str| {
            let Some(v) = Version::parse(version) else {
                return;
            };
            if v.parts.is_empty() {
                return;
            }
            let version = version.trim_start_matches(['v', 'V']).to_string();
            if !out
                .iter()
                .any(|o| o.ecosystem == p.ecosystem && o.name == p.name && o.version == version)
            {
                out.push(PackageRecord {
                    version,
                    commit: commit.clone(),
                    generation: None,
                    source: Source::Tag,
                    repo: repo.to_string(),
                    ..p.clone()
                });
            }
        };
        // `name@1.2.3` (npm scoped names contain `@` too: split at the last one).
        if let Some((n, v)) = tag.rsplit_once('@')
            && !n.is_empty()
        {
            if let Some(p) = produced
                .iter()
                .find(|p| p.name == normalise_name(&p.ecosystem, n))
            {
                push(p, v);
            }
            continue;
        }
        // `sub/v1.2.3`: a nested Go module, or a named package.
        if let Some((n, v)) = tag.rsplit_once('/') {
            if let Some(p) = produced.iter().find(|p| {
                (p.ecosystem == "gomod" && p.root == n) || p.name == normalise_name(&p.ecosystem, n)
            }) {
                push(p, v);
            }
            continue;
        }
        // `name-v1.2.3`.
        if let Some((n, v)) = tag.rsplit_once("-v")
            && Version::parse(v).is_some()
            && let Some(p) = produced
                .iter()
                .find(|p| p.name == normalise_name(&p.ecosystem, n))
        {
            push(p, v);
            continue;
        }
        // `v1.2.3`: the root Go module, or the repository's only package.
        if Version::parse(tag).is_some() {
            if let Some(p) = produced
                .iter()
                .find(|p| p.ecosystem == "gomod" && p.root.is_empty())
            {
                push(p, tag);
            } else if let Some(p) = &single {
                push(p, tag);
            }
        }
    }
    out
}

/// One registry entry: which repository and commit (or tag) a version was built from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistryEntry {
    /// Ecosystem.
    pub ecosystem: String,
    /// Name.
    pub name: String,
    /// Version.
    pub version: String,
    /// Catalogue repository.
    pub repo: String,
    /// The commit, when the registry records it.
    #[serde(default)]
    pub commit: Option<String>,
    /// The tag, when it records that instead.
    #[serde(default)]
    pub tag: Option<String>,
    /// The package root in the repository.
    #[serde(default)]
    pub root: String,
}

/// Registry entries as records, resolving tags through the repository's refs. Entries for other
/// repositories, or whose tag is unknown, are skipped.
pub fn from_registry(repo: &str, entries: &[RegistryEntry], refs: &[(String, String)]) -> Vec<PackageRecord> {
    entries
        .iter()
        .filter(|e| e.repo == repo)
        .filter_map(|e| {
            let commit = match (&e.commit, &e.tag) {
                (Some(c), _) => c.clone(),
                (None, Some(t)) => refs
                    .iter()
                    .find(|(n, _)| n == &format!("refs/tags/{t}"))
                    .map(|(_, c)| c.clone())?,
                (None, None) => return None,
            };
            Some(PackageRecord {
                ecosystem: e.ecosystem.clone(),
                name: normalise_name(&e.ecosystem, &e.name),
                version: e.version.trim_start_matches(['v', 'V']).to_string(),
                repo: repo.to_string(),
                commit,
                generation: None,
                root: e.root.clone(),
                source: Source::Registry,
            })
        })
        .collect()
}

/// Records each source's packages for a repository: manifests at `head`, release tags, and any registry
/// entries. Replaces what was recorded before.
pub fn sync<S: cerag_cas::SegmentStore>(
    store: &S,
    catalog: &dyn CatalogStore,
    head: &GenerationRecord,
    refs: &[(String, String)],
    registry: &[RegistryEntry],
) -> std::result::Result<usize, crate::IndexError> {
    let manifests = from_generation(store, head)?;
    let tags = from_tags(&head.repo, refs, &manifests);
    let reg = from_registry(&head.repo, registry, refs);
    let n = manifests.len() + tags.len() + reg.len();
    catalog.put_packages(&head.repo, Source::Manifest, &manifests)?;
    catalog.put_packages(&head.repo, Source::Tag, &tags)?;
    catalog.put_packages(&head.repo, Source::Registry, &reg)?;
    Ok(n)
}

/// What resolution found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resolution {
    /// The record used.
    pub package: PackageRecord,
    /// The generation to read.
    pub generation: String,
    /// The version asked for, when it differs from the one used (INC-042).
    pub skew: Option<Skew>,
}

/// A version difference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skew {
    /// Asked for.
    pub wanted: String,
    /// Used instead.
    pub used: String,
}

/// The generation indexed at a record's commit, if any.
fn indexed(catalog: &dyn CatalogStore, r: &PackageRecord) -> Result<Option<String>> {
    if let Some(g) = &r.generation
        && catalog.generation(g)?.is_some()
    {
        return Ok(Some(g.clone()));
    }
    Ok(catalog
        .generations(&r.repo)?
        .into_iter()
        .filter(|g| g.commit == r.commit && g.kind == crate::GenerationKind::Base)
        .max_by_key(|g| g.created_at_unix)
        .map(|g| g.id))
}

/// Resolves a package version to an indexed generation. With `wanted`, its own commit's generation when
/// indexed, else the nearest indexed version (flagged). Without, the newest indexed version. `allow`
/// limits the repositories considered (the caller's read scope).
pub fn resolve(
    catalog: &dyn CatalogStore,
    ecosystem: &str,
    name: &str,
    wanted: Option<&str>,
    allow: &dyn Fn(&str) -> bool,
) -> Result<Option<Resolution>> {
    let name = normalise_name(ecosystem, name);
    let mut candidates: Vec<(PackageRecord, String)> = Vec::new();
    for r in catalog.packages(ecosystem, &name)? {
        if !allow(&r.repo) {
            continue;
        }
        if let Some(g) = indexed(catalog, &r)? {
            candidates.push((r, g));
        }
    }
    if candidates.is_empty() {
        return Ok(None);
    }
    let wanted_v = wanted.and_then(Version::parse);
    let pick = match &wanted_v {
        Some(w) => candidates
            .iter()
            .filter_map(|(r, g)| Version::parse(&r.version).map(|v| (distance(w, &v), r, g)))
            .min_by(|a, b| a.0.cmp(&b.0).then(a.1.source.cmp(&b.1.source)))
            .map(|(_, r, g)| (r.clone(), g.clone())),
        None => None,
    };
    let (package, generation) = match pick {
        Some(p) => p,
        // No version asked for (or none comparable): the newest, preferring the manifest at HEAD.
        None => candidates
            .iter()
            .max_by(|a, b| {
                let va = Version::parse(&a.0.version);
                let vb = Version::parse(&b.0.version);
                va.cmp(&vb).then(b.0.source.cmp(&a.0.source))
            })
            .cloned()
            .expect("non-empty"),
    };
    let skew = match (wanted, &wanted_v) {
        (Some(w), Some(wv)) if Version::parse(&package.version).as_ref() != Some(wv) => Some(Skew {
            wanted: w.to_string(),
            used: package.version.clone(),
        }),
        _ => None,
    };
    Ok(Some(Resolution {
        package,
        generation,
        skew,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(eco: &str, name: &str, root: &str) -> PackageRecord {
        PackageRecord {
            ecosystem: eco.into(),
            name: name.into(),
            version: "1.4.0".into(),
            repo: "r".into(),
            commit: "head".into(),
            generation: Some("g".into()),
            root: root.into(),
            source: Source::Manifest,
        }
    }

    #[test]
    fn versions_compare_numerically_with_pre_releases_first() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("1.10.0") > v("1.9.3"));
        assert!(v("v2") > v("1.99"));
        assert_eq!(v("1.2"), v("1.2.0"));
        assert!(v("1.2.0-rc.1") < v("1.2.0"));
        assert!(Version::parse("latest").is_none());
        // Same major line is nearer than another major line.
        let w = v("1.4.2");
        assert!(distance(&w, &v("1.1.0")) < distance(&w, &v("2.4.2")));
        assert!(distance(&w, &v("1.4.0")) < distance(&w, &v("1.5.0")));
    }

    #[test]
    fn names_normalise_per_ecosystem() {
        assert_eq!(normalise_name("pypi", "Acme_Core.Utils"), "acme-core-utils");
        assert_eq!(normalise_name("cargo", "acme-core"), "acme_core");
        assert_eq!(normalise_name("npm", "@acme/Core"), "@acme/Core");
    }

    #[test]
    fn tags_name_versions_of_the_right_package() {
        let refs: Vec<(String, String)> = [
            ("refs/tags/v1.2.0", "c1"),
            ("refs/tags/@acme/ui@3.0.1", "c2"),
            ("refs/tags/server-v0.9.0", "c3"),
            ("refs/tags/tools/v0.2.0", "c4"),
            ("refs/tags/nightly", "c5"),
            ("refs/heads/main", "c6"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        let produced = vec![
            rec("gomod", "github.com/acme/mono", ""),
            rec("gomod", "github.com/acme/mono/tools", "tools"),
            rec("npm", "@acme/ui", "ui"),
            rec("cargo", "server", "server"),
        ];
        let tags = from_tags("r", &refs, &produced);
        let got: Vec<(&str, &str, &str)> = tags
            .iter()
            .map(|t| (t.name.as_str(), t.version.as_str(), t.commit.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("github.com/acme/mono", "1.2.0", "c1"),
                ("@acme/ui", "3.0.1", "c2"),
                ("server", "0.9.0", "c3"),
                ("github.com/acme/mono/tools", "0.2.0", "c4"),
            ]
        );
        assert!(
            tags.iter()
                .all(|t| t.source == Source::Tag && t.generation.is_none())
        );
        // A plain `v1.2.0` names a repository's only package.
        let one = from_tags("r", &refs[..1], &[rec("pypi", "acme-core", "")]);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].version, "1.2.0");
        // With several non-Go packages it is ambiguous and skipped.
        assert!(from_tags("r", &refs[..1], &produced[2..]).is_empty());
    }

    #[test]
    fn registry_entries_resolve_tags() {
        let refs = vec![("refs/tags/v2.0.0".to_string(), "c9".to_string())];
        let e = |tag: Option<&str>, commit: Option<&str>, repo: &str| RegistryEntry {
            ecosystem: "pypi".into(),
            name: "Acme_Core".into(),
            version: "v2.0.0".into(),
            repo: repo.into(),
            commit: commit.map(String::from),
            tag: tag.map(String::from),
            root: String::new(),
        };
        let got = from_registry(
            "r",
            &[
                e(Some("v2.0.0"), None, "r"),
                e(None, Some("c7"), "r"),
                e(Some("v9"), None, "r"),
                e(None, Some("c1"), "other"),
            ],
            &refs,
        );
        assert_eq!(got.len(), 2);
        assert_eq!(
            (
                got[0].name.as_str(),
                got[0].version.as_str(),
                got[0].commit.as_str()
            ),
            ("acme-core", "2.0.0", "c9")
        );
        assert_eq!(got[1].commit, "c7");
    }
}
