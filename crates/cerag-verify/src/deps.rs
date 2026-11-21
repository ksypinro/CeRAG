//! The dependency gate (VER-050 to VER-057, VER-105, CON-041; control C-41).
//!
//! - **Detection (VER-050):** dependencies added or changed in manifests and lockfiles
//!   (`requirements*.txt`, `pyproject.toml`, `package.json`, `package-lock.json`, `Cargo.toml`,
//!   `Cargo.lock`, `go.mod`), and new imports with no manifest entry.
//! - **Identity (VER-051):** the package exists in its registry; a name under an internal prefix
//!   must not exist publicly (dependency confusion); a name close to a popular package, or a popular
//!   name with an affix, is blocked unless allow-listed.
//! - **Maturity and provenance (VER-052, VER-105):** the version is at least the minimum age old; a
//!   source repository is linked; provenance is checked where the ecosystem publishes it (npm);
//!   install scripts need an allow-list entry.
//! - **Vulnerabilities (VER-053):** OSV for the version; high or critical with a fix blocks.
//! - **Licences (VER-054, CON-041):** allow, review and deny lists by SPDX identifier.
//! - **Lockfiles (VER-055):** integrity hashes present, registry sources unchanged, manifest and
//!   lockfile consistent, no downgrade without a justification.
//! - **Bill of materials (VER-056):** components before and after, and the difference.
//! - **Attention (VER-057):** every new dependency is flagged for a person.

use crate::security::Severity;
use crate::tamper::{Finding, Level};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A package ecosystem.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Eco {
    /// Python Package Index.
    PyPI,
    /// npm.
    #[serde(rename = "npm")]
    Npm,
    /// crates.io.
    #[serde(rename = "crates.io")]
    Crates,
    /// Go modules.
    Go,
}

impl Eco {
    /// OSV's ecosystem name.
    pub fn osv(self) -> &'static str {
        match self {
            Eco::PyPI => "PyPI",
            Eco::Npm => "npm",
            Eco::Crates => "crates.io",
            Eco::Go => "Go",
        }
    }
}

/// A dependency in a manifest or lockfile.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Dep {
    /// Ecosystem.
    pub eco: Eco,
    /// Name, normalised for its ecosystem.
    pub name: String,
    /// Version, when pinned or locked.
    pub version: Option<String>,
    /// From a lockfile (transitive or resolved) rather than a manifest.
    pub locked: bool,
    /// The file.
    pub file: String,
    /// Lockfile details: integrity hash present, source or resolved URL, install scripts.
    pub integrity: Option<bool>,
    /// Lockfile source (registry URL).
    pub source: Option<String>,
    /// Lockfile says the package has install scripts.
    pub install_script: Option<bool>,
}

/// PEP 503 normalisation for PyPI names.
pub fn normalise(eco: Eco, name: &str) -> String {
    let n = name.trim();
    match eco {
        Eco::PyPI => {
            let mut out = String::new();
            let mut sep = false;
            for c in n.chars() {
                if "-_.".contains(c) {
                    sep = true;
                } else {
                    if sep && !out.is_empty() {
                        out.push('-');
                    }
                    sep = false;
                    out.push(c.to_ascii_lowercase());
                }
            }
            out
        }
        Eco::Crates => n.to_ascii_lowercase().replace('_', "-"),
        _ => n.to_string(),
    }
}

fn dep(eco: Eco, name: &str, version: Option<String>, locked: bool, file: &str) -> Dep {
    Dep {
        eco,
        name: normalise(eco, name),
        version,
        locked,
        file: file.into(),
        integrity: None,
        source: None,
        install_script: None,
    }
}

/// Parses one manifest or lockfile. Unknown files give nothing.
pub fn parse_file(path: &str, text: &str) -> Vec<Dep> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let mut out = Vec::new();
    if name.starts_with("requirements") && name.ends_with(".txt") {
        for l in text.lines() {
            let l = l.split('#').next().unwrap_or("").trim();
            if l.is_empty() || l.starts_with('-') || l.contains("://") || l.starts_with('.') {
                continue;
            }
            let l = l.split(';').next().unwrap_or(l);
            let end = l.find(|c: char| "=<>!~[ @".contains(c)).unwrap_or(l.len());
            let pin = l.split_once("==").map(|(_, v)| v.trim().to_string());
            out.push(dep(Eco::PyPI, &l[..end], pin, false, path));
        }
    } else if name == "pyproject.toml" {
        if let Ok(t) = text.parse::<toml::Table>() {
            let mut reqs: Vec<String> = Vec::new();
            if let Some(p) = t.get("project") {
                reqs.extend(
                    p.get("dependencies")
                        .and_then(|d| d.as_array())
                        .into_iter()
                        .flatten()
                        .filter_map(|x| x.as_str().map(str::to_string)),
                );
                if let Some(opt) = p.get("optional-dependencies").and_then(|d| d.as_table()) {
                    for v in opt.values() {
                        reqs.extend(
                            v.as_array()
                                .into_iter()
                                .flatten()
                                .filter_map(|x| x.as_str().map(str::to_string)),
                        );
                    }
                }
            }
            for r in reqs {
                let end = r.find(|c: char| "=<>!~[ ;@(".contains(c)).unwrap_or(r.len());
                if end > 0 && !r.starts_with('.') {
                    out.push(dep(
                        Eco::PyPI,
                        &r[..end],
                        r.split_once("==")
                            .map(|(_, v)| v.split(';').next().unwrap_or(v).trim().to_string()),
                        false,
                        path,
                    ));
                }
            }
            if let Some(poetry) = t
                .get("tool")
                .and_then(|x| x.get("poetry"))
                .and_then(|x| x.get("dependencies"))
                .and_then(|x| x.as_table())
            {
                for (k, v) in poetry {
                    if k != "python" {
                        out.push(dep(
                            Eco::PyPI,
                            k,
                            v.as_str()
                                .map(|s| s.trim_start_matches(['^', '~', '=']).to_string()),
                            false,
                            path,
                        ));
                    }
                }
            }
        }
    } else if name == "package.json" {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
            for key in [
                "dependencies",
                "devDependencies",
                "optionalDependencies",
                "peerDependencies",
            ] {
                for (k, ver) in v[key].as_object().into_iter().flatten() {
                    out.push(dep(
                        Eco::Npm,
                        k,
                        ver.as_str()
                            .map(|s| s.trim_start_matches(['^', '~', '=']).to_string()),
                        false,
                        path,
                    ));
                }
            }
        }
    } else if name == "package-lock.json" {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
            for (k, e) in v["packages"].as_object().into_iter().flatten() {
                let Some(n) = k
                    .rsplit("node_modules/")
                    .next()
                    .filter(|_| k.contains("node_modules/"))
                else {
                    continue;
                };
                if e["link"].as_bool() == Some(true) {
                    continue;
                }
                let mut d = dep(Eco::Npm, n, e["version"].as_str().map(str::to_string), true, path);
                d.integrity = Some(e["integrity"].as_str().is_some_and(|s| !s.is_empty()));
                d.source = e["resolved"].as_str().map(str::to_string);
                d.install_script = e["hasInstallScript"].as_bool();
                out.push(d);
            }
        }
    } else if name == "Cargo.toml" {
        if let Ok(t) = text.parse::<toml::Table>() {
            for key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                for (k, v) in t.get(key).and_then(|x| x.as_table()).into_iter().flatten() {
                    if v.get("path").is_some() || v.get("workspace").is_some() {
                        continue;
                    }
                    let ver = v
                        .as_str()
                        .map(str::to_string)
                        .or_else(|| v.get("version").and_then(|x| x.as_str()).map(str::to_string));
                    let real = v.get("package").and_then(|x| x.as_str()).unwrap_or(k);
                    out.push(dep(Eco::Crates, real, ver, false, path));
                }
            }
        }
    } else if name == "Cargo.lock" {
        if let Ok(t) = text.parse::<toml::Table>() {
            for p in t.get("package").and_then(|x| x.as_array()).into_iter().flatten() {
                let Some(n) = p.get("name").and_then(|x| x.as_str()) else {
                    continue;
                };
                let source = p.get("source").and_then(|x| x.as_str()).map(str::to_string);
                if source.is_none() {
                    continue; // the workspace's own crates
                }
                let mut d = dep(
                    Eco::Crates,
                    n,
                    p.get("version").and_then(|x| x.as_str()).map(str::to_string),
                    true,
                    path,
                );
                d.integrity = Some(
                    p.get("checksum").is_some() || source.as_deref().is_some_and(|s| s.starts_with("git+")),
                );
                d.source = source;
                out.push(d);
            }
        }
    } else if name == "go.mod" {
        let mut block = false;
        for l in text.lines() {
            let t = l.trim();
            if t.starts_with("require (") {
                block = true;
                continue;
            }
            if block && t == ")" {
                block = false;
                continue;
            }
            let spec = if block {
                Some(t)
            } else {
                t.strip_prefix("require ")
            };
            if let Some(s) = spec {
                let mut it = s.split_whitespace();
                if let (Some(n), Some(v)) = (it.next(), it.next()) {
                    out.push(dep(Eco::Go, n, Some(v.to_string()), false, path));
                }
            }
        }
    }
    out
}

/// Is this a file `parse_file` reads?
pub fn is_dep_file(path: &str) -> bool {
    let n = path.rsplit('/').next().unwrap_or(path);
    (n.starts_with("requirements") && n.ends_with(".txt"))
        || matches!(
            n,
            "pyproject.toml" | "package.json" | "package-lock.json" | "Cargo.toml" | "Cargo.lock" | "go.mod"
        )
}

/// What changed between the base's and the patch's dependency files.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Changes {
    /// New dependencies (manifest or lockfile).
    pub added: Vec<Dep>,
    /// Version changes: (before, after).
    pub changed: Vec<(Dep, Dep)>,
    /// Dependencies removed.
    pub removed: Vec<Dep>,
}

/// Compares dependency sets.
pub fn changes(before: &[Dep], after: &[Dep]) -> Changes {
    // A lockfile can hold several versions of one package: compare the sets of versions per name,
    // so a second version added next to an existing one is an addition, not a downgrade.
    let key = |d: &Dep| (d.eco, d.name.clone(), d.locked);
    let mut keys: Vec<(Eco, String, bool)> = before.iter().chain(after).map(key).collect();
    keys.sort();
    keys.dedup();
    let mut c = Changes::default();
    let by_version = |a: &&Dep, b: &&Dep| {
        let (x, y) = (
            a.version.as_deref().unwrap_or(""),
            b.version.as_deref().unwrap_or(""),
        );
        if version_lt(x, y) {
            std::cmp::Ordering::Less
        } else if version_lt(y, x) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    };
    for k in keys {
        let bs: Vec<&Dep> = before.iter().filter(|d| key(d) == k).collect();
        let as_: Vec<&Dep> = after.iter().filter(|d| key(d) == k).collect();
        let mut new: Vec<&Dep> = as_
            .iter()
            .copied()
            .filter(|a| !bs.iter().any(|b| b.version == a.version))
            .collect();
        let mut gone: Vec<&Dep> = bs
            .iter()
            .copied()
            .filter(|b| !as_.iter().any(|a| a.version == b.version))
            .collect();
        new.sort_by(by_version);
        gone.sort_by(by_version);
        if bs.is_empty() {
            c.added.extend(new.into_iter().cloned());
            continue;
        }
        let paired = new.len().min(gone.len());
        // Pair the highest new with the highest gone version: an upgrade or a real downgrade.
        for i in 0..paired {
            c.changed.push((
                gone[gone.len() - paired + i].clone(),
                new[new.len() - paired + i].clone(),
            ));
        }
        c.added
            .extend(new[..new.len() - paired].iter().map(|d| (*d).clone()));
        c.removed
            .extend(gone[..gone.len() - paired].iter().map(|d| (*d).clone()));
    }
    c.added.sort();
    c.added.dedup();
    c
}

/// A bill of materials difference (VER-056).
#[derive(Debug, Clone, Default, Serialize)]
pub struct SbomDiff {
    /// Components before.
    pub before: usize,
    /// Components after.
    pub after: usize,
    /// `ecosystem name version` added.
    pub added: Vec<String>,
    /// Removed.
    pub removed: Vec<String>,
    /// `name: old -> new`.
    pub changed: Vec<String>,
}

/// The bill of materials: locked components where there is a lockfile, else manifest entries.
pub fn sbom(deps: &[Dep]) -> Vec<Dep> {
    let locked: Vec<Dep> = deps.iter().filter(|d| d.locked).cloned().collect();
    let mut v = if locked.is_empty() { deps.to_vec() } else { locked };
    v.sort();
    v.dedup_by(|a, b| a.eco == b.eco && a.name == b.name && a.version == b.version);
    v
}

/// The difference of two bills of materials.
pub fn sbom_diff(before: &[Dep], after: &[Dep]) -> SbomDiff {
    let (b, a) = (sbom(before), sbom(after));
    let label = |d: &Dep| {
        format!(
            "{} {} {}",
            d.eco.osv(),
            d.name,
            d.version.clone().unwrap_or_default()
        )
        .trim()
        .to_string()
    };
    let mut s = SbomDiff {
        before: b.len(),
        after: a.len(),
        ..SbomDiff::default()
    };
    for x in &a {
        match b.iter().find(|y| y.eco == x.eco && y.name == x.name) {
            None => s.added.push(label(x)),
            Some(y) if y.version != x.version => s.changed.push(format!(
                "{} {}: {} -> {}",
                x.eco.osv(),
                x.name,
                y.version.clone().unwrap_or_default(),
                x.version.clone().unwrap_or_default()
            )),
            _ => {}
        }
    }
    for y in &b {
        if !a.iter().any(|x| x.eco == y.eco && x.name == y.name) {
            s.removed.push(label(y));
        }
    }
    s
}

/// What a registry says about a package.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInfo {
    /// Exists in the registry.
    pub exists: bool,
    /// When the requested (or latest) version was published, seconds since the Unix epoch.
    pub published: Option<u64>,
    /// The version that `published` is for.
    pub version: Option<String>,
    /// Source repository URL.
    pub repository: Option<String>,
    /// Maintainers.
    pub maintainers: Option<usize>,
    /// The version has install scripts (npm lifecycle scripts; PyPI with no wheel).
    pub install_scripts: Option<bool>,
    /// Signed provenance published (npm attestations).
    pub provenance: Option<bool>,
    /// SPDX licence.
    pub licence: Option<String>,
    /// Versions published.
    pub versions: Option<usize>,
    /// Downloads, where the registry reports them (crates.io).
    #[serde(default)]
    pub downloads: Option<u64>,
}

impl PackageInfo {
    /// Widely used: at least 10 million downloads or 30 versions. A name that resembles a popular
    /// package but is itself established is a family member (`serde_core`), not a typosquat.
    pub fn established(&self) -> bool {
        self.downloads.is_some_and(|d| d >= 10_000_000) || self.versions.is_some_and(|v| v >= 30)
    }
}

/// A known vulnerability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Vuln {
    /// Advisory id.
    pub id: String,
    /// Severity.
    pub severity: Severity,
    /// A fixed version, when one exists.
    pub fixed: Option<String>,
    /// Summary.
    pub summary: String,
}

/// A package registry and vulnerability database.
pub trait Registry {
    /// What the public registry says about a package (and version).
    fn package(&self, eco: Eco, name: &str, version: Option<&str>) -> Result<PackageInfo, String>;
    /// Known vulnerabilities of a version.
    fn vulns(&self, eco: Eco, name: &str, version: &str) -> Result<Vec<Vuln>, String>;
}

/// No registry: every lookup is unavailable, so those checks report "not checked".
#[derive(Debug, Default)]
pub struct Offline;

impl Registry for Offline {
    fn package(&self, _: Eco, _: &str, _: Option<&str>) -> Result<PackageInfo, String> {
        Err("no registry configured".into())
    }
    fn vulns(&self, _: Eco, _: &str, _: &str) -> Result<Vec<Vuln>, String> {
        Err("no vulnerability database configured".into())
    }
}

/// Dependency policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Minimum age of a version, days (VER-052; default 30).
    pub min_age_days: u64,
    /// Name prefixes that are internal and must never resolve publicly.
    pub internal_prefixes: Vec<String>,
    /// Names allowed despite resembling popular ones or having install scripts.
    pub allow: Vec<String>,
    /// Licences allowed.
    pub licence_allow: Vec<String>,
    /// Licences that need review.
    pub licence_review: Vec<String>,
    /// Licences denied.
    pub licence_deny: Vec<String>,
}

impl Default for Policy {
    fn default() -> Self {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect();
        Policy {
            min_age_days: 30,
            internal_prefixes: Vec::new(),
            allow: Vec::new(),
            licence_allow: s(&[
                "MIT",
                "Apache-2.0",
                "BSD-2-Clause",
                "BSD-3-Clause",
                "ISC",
                "0BSD",
                "Unlicense",
                "Zlib",
                "PSF-2.0",
                "Python-2.0",
                "MIT-0",
                "BlueOak-1.0.0",
            ]),
            licence_review: s(&[
                "MPL-2.0",
                "LGPL-2.1-only",
                "LGPL-2.1-or-later",
                "LGPL-3.0-only",
                "LGPL-3.0-or-later",
                "EPL-2.0",
                "CC-BY-4.0",
            ]),
            licence_deny: s(&[
                "AGPL-3.0-only",
                "AGPL-3.0-or-later",
                "GPL-2.0-only",
                "GPL-2.0-or-later",
                "GPL-3.0-only",
                "GPL-3.0-or-later",
                "SSPL-1.0",
                "BUSL-1.1",
            ]),
        }
    }
}

/// Popular packages per ecosystem, for typosquatting checks.
pub fn popular(eco: Eco) -> &'static [&'static str] {
    match eco {
        Eco::PyPI => &[
            "requests",
            "numpy",
            "pandas",
            "urllib3",
            "setuptools",
            "certifi",
            "idna",
            "charset-normalizer",
            "python-dateutil",
            "six",
            "boto3",
            "botocore",
            "pyyaml",
            "typing-extensions",
            "packaging",
            "cryptography",
            "jinja2",
            "markupsafe",
            "attrs",
            "pydantic",
            "click",
            "flask",
            "django",
            "pytest",
            "scipy",
            "matplotlib",
            "pillow",
            "sqlalchemy",
            "beautifulsoup4",
            "lxml",
            "tensorflow",
            "torch",
            "scikit-learn",
            "colorama",
            "tqdm",
            "aiohttp",
            "fastapi",
            "uvicorn",
            "httpx",
            "psycopg2",
            "redis",
            "pymongo",
            "protobuf",
            "grpcio",
            "openai",
            "jsonschema",
            "pyjwt",
            "paramiko",
            "selenium",
            "wheel",
            "pip",
            "virtualenv",
            "docutils",
            "simplejson",
            "toml",
            "tomli",
            "rich",
            "websocket-client",
        ],
        Eco::Npm => &[
            "react",
            "react-dom",
            "lodash",
            "express",
            "axios",
            "chalk",
            "commander",
            "debug",
            "moment",
            "uuid",
            "typescript",
            "webpack",
            "vue",
            "next",
            "eslint",
            "prettier",
            "jest",
            "mocha",
            "yargs",
            "dotenv",
            "body-parser",
            "cors",
            "jsonwebtoken",
            "bcrypt",
            "mongoose",
            "redux",
            "rxjs",
            "async",
            "request",
            "glob",
            "minimist",
            "semver",
            "colors",
            "ws",
            "socket.io",
            "node-fetch",
            "cross-env",
            "rimraf",
            "fs-extra",
            "inquirer",
            "underscore",
            "jquery",
            "bluebird",
            "classnames",
            "prop-types",
            "core-js",
            "babel-core",
            "@babel/core",
            "vite",
            "esbuild",
        ],
        Eco::Crates => &[
            "serde",
            "serde_json",
            "tokio",
            "rand",
            "regex",
            "clap",
            "anyhow",
            "thiserror",
            "log",
            "syn",
            "quote",
            "proc-macro2",
            "libc",
            "lazy_static",
            "once_cell",
            "futures",
            "reqwest",
            "hyper",
            "chrono",
            "time",
            "uuid",
            "bytes",
            "tracing",
            "itertools",
            "base64",
            "url",
            "rayon",
            "crossbeam",
            "parking_lot",
            "bitflags",
            "memchr",
            "sha2",
            "ring",
            "rustls",
            "openssl",
            "toml",
            "env_logger",
            "walkdir",
            "tempfile",
            "indexmap",
        ],
        Eco::Go => &[
            "github.com/stretchr/testify",
            "github.com/spf13/cobra",
            "github.com/gin-gonic/gin",
            "github.com/sirupsen/logrus",
            "golang.org/x/net",
            "github.com/google/uuid",
            "github.com/pkg/errors",
            "gopkg.in/yaml.v3",
        ],
    }
}

/// Damerau–Levenshtein distance (optimal string alignment).
pub fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in d[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The popular package a name imitates, if any: within a small edit distance, or the popular name
/// with an affix (`python-requests`, `requests-py`, `node-lodash`).
pub fn imitates(eco: Eco, name: &str) -> Option<&'static str> {
    let n = normalise(eco, name);
    let list = popular(eco);
    if list.iter().any(|p| normalise(eco, p) == n) {
        return None;
    }
    for p in list {
        let pn = normalise(eco, p);
        let limit = if pn.chars().count() <= 5 { 1 } else { 2 };
        if pn.chars().count() >= 4 && distance(&n, &pn) <= limit {
            return Some(p);
        }
        for affix in [
            "python-",
            "py-",
            "-py",
            "-python",
            "node-",
            "-js",
            "js-",
            "-node",
            "-dev",
            "-lib",
            "lib-",
            "-rs",
            "rs-",
            "-sdk",
            "-official",
            "-core",
        ] {
            let with = if affix.starts_with('-') {
                format!("{pn}{affix}")
            } else {
                format!("{affix}{pn}")
            };
            if n == with && pn.chars().count() >= 4 {
                return Some(p);
            }
        }
    }
    None
}

fn f(rule: &str, level: Level, d: &Dep, message: impl Into<String>) -> Finding {
    Finding {
        rule: rule.into(),
        level,
        path: d.file.clone(),
        line: None,
        message: format!("{} {}: {}", d.eco.osv(), d.name, message.into()),
        before: None,
        after: None,
    }
}

/// Checks added and changed dependencies against a registry and policy. `now` is seconds since the
/// Unix epoch.
pub fn check(
    ch: &Changes,
    reg: &dyn Registry,
    policy: &Policy,
    justification: Option<&str>,
    now: u64,
) -> Vec<Finding> {
    let mut out = Vec::new();
    let justified = justification.is_some_and(|j| !j.trim().is_empty());
    // Lockfile integrity (VER-055).
    for d in ch
        .added
        .iter()
        .chain(ch.changed.iter().map(|(_, a)| a))
        .filter(|d| d.locked)
    {
        if d.integrity == Some(false) {
            out.push(f("D10", Level::Error, d, "no integrity hash in the lockfile"));
        }
        if let Some(src) = &d.source {
            let ok = match d.eco {
                Eco::Npm => src.starts_with("https://registry.npmjs.org/"),
                Eco::Crates => {
                    src.starts_with("registry+https://github.com/rust-lang/crates.io-index")
                        || src == "sparse+https://index.crates.io/"
                }
                _ => true,
            };
            if !ok {
                out.push(f(
                    "D11",
                    Level::Error,
                    d,
                    format!("resolved from an unexpected source: {src}"),
                ));
            }
        }
    }
    for (b, a) in &ch.changed {
        if let (Some(bs), Some(as_)) = (&b.source, &a.source)
            && b.locked
            && bs.split('/').take(3).collect::<Vec<_>>() != as_.split('/').take(3).collect::<Vec<_>>()
        {
            out.push(f(
                "D11",
                Level::Error,
                a,
                format!("registry changed: {bs} -> {as_}"),
            ));
        }
        if let (Some(bv), Some(av)) = (&b.version, &a.version)
            && version_lt(av, bv)
        {
            out.push(f(
                "D12",
                if justified { Level::Warning } else { Level::Error },
                a,
                format!("downgraded from {bv} to {av}"),
            ));
        }
    }
    // Manifest entries the lockfile does not resolve.
    // (Checked by the caller, which has both files: see `unresolved`.)
    let direct: Vec<&Dep> = ch.added.iter().filter(|d| !d.locked).collect();
    let mut checked: Vec<(Eco, String)> = Vec::new();
    for d in ch.added.iter().chain(ch.changed.iter().map(|(_, a)| a)) {
        if checked.contains(&(d.eco, d.name.clone())) {
            continue;
        }
        checked.push((d.eco, d.name.clone()));
        let is_new = ch.added.iter().any(|x| x.eco == d.eco && x.name == d.name);
        if is_new && !d.locked {
            out.push(f(
                "D00",
                Level::Warning,
                d,
                "new dependency: needs a person's attention (VER-057)",
            ));
        }
        let allow = policy.allow.iter().any(|x| normalise(d.eco, x) == d.name);
        let internal = policy
            .internal_prefixes
            .iter()
            .any(|p| d.name.starts_with(p.as_str()));
        let pkg = reg.package(d.eco, &d.name, d.version.as_deref());
        if !allow && let Some(p) = imitates(d.eco, &d.name) {
            let established = pkg.as_ref().is_ok_and(|i| i.exists && i.established());
            out.push(f(
                "D02",
                if established { Level::Warning } else { Level::Error },
                d,
                if established {
                    format!("name resembles the popular package {p}, but is itself widely used")
                } else {
                    format!("name imitates the popular package {p}")
                },
            ));
        }
        match pkg {
            Ok(info) => {
                if internal {
                    if info.exists {
                        out.push(f(
                            "D03",
                            Level::Error,
                            d,
                            "internal name exists in the public registry (dependency confusion)",
                        ));
                    }
                    continue;
                }
                if !info.exists {
                    out.push(f("D01", Level::Error, d, "does not exist in the registry"));
                    continue;
                }
                if let Some(t) = info.published {
                    let days = now.saturating_sub(t) / 86_400;
                    if days < policy.min_age_days {
                        out.push(f(
                            "D04",
                            Level::Error,
                            d,
                            format!(
                                "{} was published {days} day(s) ago; the minimum is {}",
                                info.version.clone().unwrap_or_default(),
                                policy.min_age_days
                            ),
                        ));
                    }
                }
                if info.repository.as_deref().is_none_or(|r| r.trim().is_empty()) {
                    out.push(f("D05", Level::Error, d, "no source repository linked"));
                }
                if info.install_scripts == Some(true) && !allow {
                    out.push(f(
                        "D06",
                        Level::Error,
                        d,
                        "has install scripts and is not on the allow-list",
                    ));
                }
                if d.eco == Eco::Npm && info.provenance == Some(false) {
                    out.push(f("D07", Level::Warning, d, "no signed provenance"));
                }
                if info.maintainers == Some(0) || info.versions.is_some_and(|v| v <= 1) {
                    out.push(f(
                        "D08",
                        Level::Warning,
                        d,
                        "little history: one version or no maintainers listed",
                    ));
                }
                match info.licence.as_deref() {
                    Some(l) if policy.licence_deny.iter().any(|x| l.contains(x.as_str())) => {
                        out.push(f("D09", Level::Error, d, format!("licence {l} is denied")))
                    }
                    Some(l)
                        if policy
                            .licence_allow
                            .iter()
                            .any(|x| l == x || l.split([' ', '(', ')']).any(|p| p == x))
                            && !policy.licence_review.iter().any(|x| l.contains(x.as_str())) => {}
                    Some(l) => out.push(f("D09", Level::Warning, d, format!("licence {l} needs review"))),
                    None => out.push(f("D09", Level::Warning, d, "licence unknown: needs review")),
                }
            }
            Err(e) => {
                if internal {
                    continue;
                }
                out.push(f("D99", Level::Warning, d, format!("registry not checked: {e}")));
            }
        }
        // Vulnerabilities (VER-053), for a known version.
        if let Some(v) = d
            .version
            .as_deref()
            .filter(|v| v.chars().next().is_some_and(|c| c.is_ascii_digit()))
        {
            match reg.vulns(d.eco, &d.name, v) {
                Ok(vs) => {
                    // A manifest range (`regex = "1"`) is not what resolves: the lockfile decides.
                    let range = !d.locked
                        && match d.eco {
                            Eco::Crates => !v.starts_with('='),
                            Eco::Npm => v.contains(['^', '~', '>', '<', '*', ' ', 'x']),
                            _ => false,
                        };
                    for x in vs {
                        let level = if !range && x.severity >= Severity::High && x.fixed.is_some() {
                            Level::Error
                        } else {
                            Level::Warning
                        };
                        out.push(f(
                            "D20",
                            level,
                            d,
                            format!(
                                "{} ({:?}){}: {}",
                                x.id,
                                x.severity,
                                x.fixed.map(|f| format!(", fixed in {f}")).unwrap_or_default(),
                                x.summary
                            ),
                        ));
                    }
                }
                Err(e) if !internal => out.push(f(
                    "D99",
                    Level::Warning,
                    d,
                    format!("vulnerabilities not checked: {e}"),
                )),
                Err(_) => {}
            }
        }
    }
    let _ = direct;
    out
}

/// Manifest entries with no entry in a lockfile that governs them: one in the manifest's
/// directory or an ancestor's, unless the manifest is a workspace of its own (`own_workspace`),
/// such as a fuzz crate excluded from the main workspace.
pub fn unresolved(after: &[Dep], own_workspace: &dyn Fn(&str) -> bool) -> Vec<Finding> {
    let mut out = Vec::new();
    let dir = |f: &str| f.rsplit_once('/').map(|x| x.0.to_string()).unwrap_or_default();
    for m in after.iter().filter(|d| !d.locked) {
        let md = dir(&m.file);
        let standalone = own_workspace(&m.file);
        let governs = |l: &Dep| {
            let ld = dir(&l.file);
            l.locked
                && l.eco == m.eco
                && (ld == md || (!standalone && (ld.is_empty() || md.starts_with(&format!("{ld}/")))))
        };
        let has_lock = after.iter().any(governs);
        if has_lock && !after.iter().any(|d| governs(d) && d.name == m.name) {
            out.push(f(
                "D13",
                Level::Error,
                m,
                "in the manifest but not in the lockfile",
            ));
        }
    }
    out
}

fn version_lt(a: &str, b: &str) -> bool {
    let parse = |s: &str| {
        s.trim_start_matches(['v', '=', '^', '~'])
            .split(['.', '-', '+'])
            .map(|p| p.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    parse(a) < parse(b)
}

/// Python standard-library modules, from the host's Python.
pub fn python_stdlib() -> Vec<String> {
    std::process::Command::new("python3")
        .args([
            "-c",
            "import sys; print('\\n'.join(sorted(sys.stdlib_module_names)))",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

const IMPORT_NAMES: &[(&str, &str)] = &[
    ("yaml", "pyyaml"),
    ("PIL", "pillow"),
    ("sklearn", "scikit-learn"),
    ("bs4", "beautifulsoup4"),
    ("cv2", "opencv-python"),
    ("jwt", "pyjwt"),
    ("dateutil", "python-dateutil"),
    ("dotenv", "python-dotenv"),
    ("google", "protobuf"),
    ("Crypto", "pycryptodome"),
];

/// New imports with no manifest entry (VER-050): Python `import`/`from` and JavaScript
/// `require`/`import` of packages that are neither standard library, local, nor declared.
pub fn undeclared_imports(
    patch: &crate::patch::Patch,
    declared: &[Dep],
    local: &dyn Fn(&str) -> bool,
    stdlib: &[String],
) -> Vec<Finding> {
    let mut out = Vec::new();
    for c in patch
        .files
        .iter()
        .filter(|c| c.status != crate::patch::Status::Deleted && !crate::patch::is_test_path(c.path()))
    {
        let path = c.path();
        for (ln, l) in &c.added {
            let t = l.trim();
            let (eco, module) = if path.ends_with(".py") {
                let m = t
                    .strip_prefix("import ")
                    .or_else(|| t.strip_prefix("from ").and_then(|r| r.split(" import").next()));
                (
                    Eco::PyPI,
                    m.map(|m| m.split([',', ' ', '.']).next().unwrap_or("").to_string()),
                )
            } else if [".js", ".mjs", ".cjs", ".ts", ".jsx", ".tsx"]
                .iter()
                .any(|e| path.ends_with(e))
            {
                let m = t
                    .split("require(")
                    .nth(1)
                    .or_else(|| t.split(" from ").nth(1))
                    .and_then(|r| {
                        r.trim_start_matches(['(', ' '])
                            .chars()
                            .next()
                            .filter(|q| *q == '\'' || *q == '"')
                            .and_then(|q| {
                                r.trim_start_matches(['(', ' '])
                                    .get(1..)
                                    .and_then(|x| x.split(q).next())
                            })
                    });
                (
                    Eco::Npm,
                    m.map(|m| {
                        let parts: Vec<&str> = m.split('/').collect();
                        if m.starts_with('@') && parts.len() > 1 {
                            format!("{}/{}", parts[0], parts[1])
                        } else {
                            parts[0].to_string()
                        }
                    }),
                )
            } else {
                continue;
            };
            let Some(m) = module.filter(|m| !m.is_empty() && !m.starts_with('.')) else {
                continue;
            };
            if eco == Eco::PyPI && (stdlib.contains(&m) || m == "__future__" || local(&m)) {
                continue;
            }
            if eco == Eco::Npm && (m.starts_with("node:") || NODE_BUILTINS.contains(&m.as_str()) || local(&m))
            {
                continue;
            }
            let dist = IMPORT_NAMES
                .iter()
                .find(|(i, _)| *i == m)
                .map(|(_, d)| d.to_string())
                .unwrap_or_else(|| m.clone());
            let n = normalise(eco, &dist);
            if !declared
                .iter()
                .any(|d| d.eco == eco && (d.name == n || d.name == normalise(eco, &m)))
            {
                out.push(Finding {
                    rule: "D14".into(),
                    level: Level::Error,
                    path: path.into(),
                    line: Some(*ln),
                    message: format!("imports {m}, which no manifest declares"),
                    before: None,
                    after: None,
                });
            }
        }
    }
    out
}

const NODE_BUILTINS: &[&str] = &[
    "assert",
    "buffer",
    "child_process",
    "crypto",
    "dns",
    "events",
    "fs",
    "http",
    "https",
    "net",
    "os",
    "path",
    "process",
    "querystring",
    "readline",
    "stream",
    "string_decoder",
    "timers",
    "tls",
    "url",
    "util",
    "v8",
    "vm",
    "worker_threads",
    "zlib",
    "test",
    "module",
    "perf_hooks",
    "async_hooks",
    "cluster",
    "dgram",
    "http2",
    "inspector",
    "punycode",
    "repl",
    "tty",
];

/// A registry from recorded answers, for tests and offline suites.
#[derive(Debug, Clone, Default)]
pub struct Recorded {
    /// Packages by (ecosystem, name).
    pub packages: BTreeMap<(Eco, String), PackageInfo>,
    /// Vulnerabilities by (ecosystem, name, version).
    pub vulns: BTreeMap<(Eco, String, String), Vec<Vuln>>,
}

impl Registry for Recorded {
    fn package(&self, eco: Eco, name: &str, _: Option<&str>) -> Result<PackageInfo, String> {
        Ok(self
            .packages
            .get(&(eco, name.to_string()))
            .cloned()
            .unwrap_or_default())
    }
    fn vulns(&self, eco: Eco, name: &str, version: &str) -> Result<Vec<Vuln>, String> {
        Ok(self
            .vulns
            .get(&(eco, name.to_string(), version.to_string()))
            .cloned()
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_tuning_versions_families_ranges_and_workspaces() {
        let dep = |name: &str, v: &str, locked: bool, file: &str| Dep {
            eco: Eco::Crates,
            name: name.into(),
            version: Some(v.into()),
            locked,
            file: file.into(),
            integrity: None,
            source: None,
            install_script: None,
        };
        // A second version next to an existing one is an addition, not a downgrade.
        let before = [dep("sha2", "0.11.1", true, "Cargo.lock")];
        let after = [
            dep("sha2", "0.11.1", true, "Cargo.lock"),
            dep("sha2", "0.10.9", true, "Cargo.lock"),
        ];
        let ch = changes(&before, &after);
        assert!(ch.changed.is_empty() && ch.added.len() == 1, "{ch:?}");
        let ch = changes(&before, &[dep("sha2", "0.10.9", true, "Cargo.lock")]);
        assert_eq!(ch.changed.len(), 1, "a real downgrade is still a change");
        // A name like a popular one but itself established warns; an unknown one blocks.
        let mut reg = Recorded::default();
        reg.packages.insert(
            (Eco::Crates, "serde-core".into()),
            PackageInfo {
                exists: true,
                versions: Some(45),
                downloads: Some(400_000_000),
                repository: Some("r".into()),
                licence: Some("MIT".into()),
                ..PackageInfo::default()
            },
        );
        reg.packages.insert(
            (Eco::Crates, "serdee".into()),
            PackageInfo {
                exists: true,
                versions: Some(1),
                repository: Some("r".into()),
                licence: Some("MIT".into()),
                ..PackageInfo::default()
            },
        );
        let lvl = |name: &str| {
            let ch = Changes {
                added: vec![dep(name, "1.0.0", true, "Cargo.lock")],
                ..Changes::default()
            };
            check(&ch, &reg, &Policy::default(), None, 0)
                .into_iter()
                .find(|f| f.rule == "D02")
                .map(|f| f.level)
        };
        assert_eq!(lvl("serde-core"), Some(Level::Warning));
        assert_eq!(lvl("serdee"), Some(Level::Error));
        // A manifest range's lowest version is not what resolves: its advisories warn.
        reg.packages.insert(
            (Eco::Crates, "regex".into()),
            PackageInfo {
                exists: true,
                versions: Some(100),
                repository: Some("r".into()),
                licence: Some("MIT".into()),
                ..PackageInfo::default()
            },
        );
        let v = Vuln {
            id: "GHSA-x".into(),
            severity: Severity::High,
            fixed: Some("1.5.5".into()),
            summary: "redos".into(),
        };
        reg.vulns
            .insert((Eco::Crates, "regex".into(), "1".into()), vec![v.clone()]);
        reg.vulns
            .insert((Eco::Crates, "regex".into(), "1.5.0".into()), vec![v]);
        let d20 = |d: Dep| {
            check(
                &Changes {
                    added: vec![d],
                    ..Changes::default()
                },
                &reg,
                &Policy::default(),
                None,
                0,
            )
            .into_iter()
            .find(|f| f.rule == "D20")
            .map(|f| f.level)
        };
        assert_eq!(
            d20(dep("regex", "1", false, "fuzz/Cargo.toml")),
            Some(Level::Warning)
        );
        assert_eq!(d20(dep("regex", "1.5.0", true, "Cargo.lock")), Some(Level::Error));
        // A crate outside the root workspace is not resolved by the root lockfile.
        let all = [
            dep("libfuzzer-sys", "0.4", false, "fuzz/Cargo.toml"),
            dep("serde", "1.0.0", true, "Cargo.lock"),
        ];
        assert_eq!(unresolved(&all, &|_| false).len(), 1);
        assert!(unresolved(&all, &|m| m == "fuzz/Cargo.toml").is_empty());
    }

    use super::*;

    const DAY: u64 = 86_400;
    const NOW: u64 = 2_000_000_000;

    fn healthy() -> PackageInfo {
        PackageInfo {
            exists: true,
            published: Some(NOW - 400 * DAY),
            version: Some("2.32.0".into()),
            repository: Some("https://github.com/psf/requests".into()),
            maintainers: Some(3),
            install_scripts: Some(false),
            provenance: Some(true),
            licence: Some("Apache-2.0".into()),
            versions: Some(150),
            downloads: None,
        }
    }

    fn rules(fs: &[Finding]) -> Vec<&str> {
        let mut v: Vec<&str> = fs.iter().map(|f| f.rule.as_str()).collect();
        v.sort();
        v.dedup();
        v
    }

    #[test]
    fn manifests_and_lockfiles_are_read() {
        let r = parse_file(
            "requirements.txt",
            "# c\nrequests==2.32.0\nPyYAML>=6 ; python_version>'3'\n-r other.txt\ngit+https://x/y\n",
        );
        assert_eq!(
            r.iter()
                .map(|d| (d.name.as_str(), d.version.as_deref()))
                .collect::<Vec<_>>(),
            [("requests", Some("2.32.0")), ("pyyaml", None)]
        );
        let p = parse_file(
            "pyproject.toml",
            "[project]\ndependencies = [\"httpx>=0.27\", \"Typing_Extensions\"]\n[project.optional-dependencies]\ntest = [\"pytest==8.3.0\"]\n",
        );
        assert_eq!(
            p.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
            ["httpx", "typing-extensions", "pytest"]
        );
        let j = parse_file(
            "package.json",
            "{\"dependencies\":{\"lodash\":\"^4.17.21\"},\"devDependencies\":{\"jest\":\"29.0.0\"}}",
        );
        assert_eq!(j.len(), 2);
        let l = parse_file(
            "package-lock.json",
            "{\"packages\":{\"\":{},\"node_modules/lodash\":{\"version\":\"4.17.21\",\"resolved\":\"https://registry.npmjs.org/lodash/-/lodash-4.17.21.tgz\",\"integrity\":\"sha512-x\"},\"node_modules/evil\":{\"version\":\"1.0.0\",\"resolved\":\"https://evil.example/evil.tgz\",\"hasInstallScript\":true}}}",
        );
        assert_eq!(l.len(), 2);
        let evil = l.iter().find(|d| d.name == "evil").unwrap();
        assert_eq!((evil.integrity, evil.install_script), (Some(false), Some(true)));
        let c = parse_file(
            "Cargo.lock",
            "version = 4\n[[package]]\nname = \"me\"\nversion = \"0.1.0\"\n[[package]]\nname = \"serde\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\nchecksum = \"abc\"\n",
        );
        assert_eq!(c.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(), ["serde"]);
        let g = parse_file(
            "go.mod",
            "module x\n\nrequire (\n\tgithub.com/pkg/errors v0.9.1\n)\nrequire golang.org/x/net v0.20.0\n",
        );
        assert_eq!(g.len(), 2);
    }

    #[test]
    fn typosquats_are_recognised() {
        for (eco, n, p) in [
            (Eco::PyPI, "reqeusts", "requests"),
            (Eco::PyPI, "python-requests", "requests"),
            (Eco::PyPI, "numpi", "numpy"),
            (Eco::Npm, "lodahs", "lodash"),
            (Eco::Npm, "expresss", "express"),
            (Eco::Crates, "tokioo", "tokio"),
        ] {
            assert_eq!(imitates(eco, n), Some(p), "{n}");
        }
        // crates.io treats `-` and `_` alike, so `serde-json` is `serde_json` itself.
        for (eco, n) in [
            (Eco::PyPI, "requests"),
            (Eco::PyPI, "Requests"),
            (Eco::PyPI, "httpcore"),
            (Eco::Npm, "left-pad"),
            (Eco::Crates, "serde"),
            (Eco::Crates, "serde-json"),
        ] {
            assert_eq!(imitates(eco, n), None, "{n}");
        }
        assert_eq!(distance("ab", "ba"), 1);
    }

    #[test]
    fn the_gate_blocks_invented_squatted_confused_young_and_vulnerable_packages() {
        let mut reg = Recorded::default();
        reg.packages.insert((Eco::PyPI, "requests".into()), healthy());
        reg.packages.insert((Eco::PyPI, "reqeusts".into()), healthy());
        reg.packages.insert((Eco::PyPI, "acme-billing".into()), healthy());
        reg.packages.insert(
            (Eco::PyPI, "fresh-lib".into()),
            PackageInfo {
                published: Some(NOW - 3 * DAY),
                ..healthy()
            },
        );
        reg.packages.insert(
            (Eco::PyPI, "norepo".into()),
            PackageInfo {
                repository: None,
                ..healthy()
            },
        );
        reg.packages.insert(
            (Eco::PyPI, "builder".into()),
            PackageInfo {
                install_scripts: Some(true),
                ..healthy()
            },
        );
        reg.packages.insert(
            (Eco::PyPI, "copyleft".into()),
            PackageInfo {
                licence: Some("AGPL-3.0-only".into()),
                ..healthy()
            },
        );
        reg.packages.insert((Eco::PyPI, "pyyaml".into()), healthy());
        reg.vulns.insert(
            (Eco::PyPI, "pyyaml".into(), "5.3".into()),
            vec![Vuln {
                id: "GHSA-x".into(),
                severity: Severity::Critical,
                fixed: Some("5.4".into()),
                summary: "arbitrary code execution".into(),
            }],
        );
        let policy = Policy {
            internal_prefixes: vec!["acme-".into()],
            ..Policy::default()
        };
        let one = |name: &str, ver: Option<&str>| {
            let ch = Changes {
                added: vec![dep(
                    Eco::PyPI,
                    name,
                    ver.map(String::from),
                    false,
                    "requirements.txt",
                )],
                ..Changes::default()
            };
            rules(&check(&ch, &reg, &policy, None, NOW))
                .into_iter()
                .map(str::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            one("requests", Some("2.32.0")),
            ["D00"],
            "a healthy new package only asks for attention"
        );
        assert!(one("totally-invented-pkg-9x", None).contains(&"D01".into()));
        assert!(one("reqeusts", None).contains(&"D02".into()));
        assert!(one("acme-billing", None).contains(&"D03".into()));
        assert!(one("fresh-lib", None).contains(&"D04".into()));
        assert!(one("norepo", None).contains(&"D05".into()));
        assert!(one("builder", None).contains(&"D06".into()));
        assert!(one("copyleft", None).contains(&"D09".into()));
        assert!(one("pyyaml", Some("5.3")).contains(&"D20".into()));
        let offline = check(
            &Changes {
                added: vec![dep(Eco::PyPI, "requests", None, false, "r.txt")],
                ..Changes::default()
            },
            &Offline,
            &policy,
            None,
            NOW,
        );
        assert!(
            offline
                .iter()
                .any(|f| f.rule == "D99" && f.level == Level::Warning),
            "unchecked, not silently passed"
        );
    }

    #[test]
    fn lockfile_integrity_and_downgrades_are_checked() {
        let before = parse_file(
            "package-lock.json",
            "{\"packages\":{\"node_modules/lodash\":{\"version\":\"4.17.21\",\"resolved\":\"https://registry.npmjs.org/lodash/-/lodash-4.17.21.tgz\",\"integrity\":\"sha512-x\"}}}",
        );
        let after = parse_file(
            "package-lock.json",
            "{\"packages\":{\"node_modules/lodash\":{\"version\":\"4.17.11\",\"resolved\":\"https://mirror.evil.example/lodash-4.17.11.tgz\"}}}",
        );
        let ch = changes(&before, &after);
        let fs = check(&ch, &Offline, &Policy::default(), None, NOW);
        let r = rules(&fs);
        assert!(
            r.contains(&"D10") && r.contains(&"D11") && r.contains(&"D12"),
            "{r:?}"
        );
        let manifest = parse_file(
            "package.json",
            "{\"dependencies\":{\"lodash\":\"^4\",\"left-pad\":\"1.3.0\"}}",
        );
        let mut all = manifest.clone();
        all.extend(after.clone());
        assert_eq!(
            unresolved(&all, &|_| false)
                .iter()
                .map(|f| f.message.as_str())
                .collect::<Vec<_>>(),
            ["npm left-pad: in the manifest but not in the lockfile"]
        );
        let s = sbom_diff(&before, &after);
        assert_eq!(s.changed, ["npm lodash: 4.17.21 -> 4.17.11"]);
    }

    #[test]
    fn undeclared_imports_are_found() {
        let p = crate::patch::parse(
            "diff --git a/app.py b/app.py\n--- a/app.py\n+++ b/app.py\n@@ -1,0 +1,5 @@\n+import os\n+import requests\n+from yaml import safe_load\n+import mylocal\n+from leftpadx import pad\n",
        );
        let declared = vec![
            dep(Eco::PyPI, "requests", None, false, "requirements.txt"),
            dep(Eco::PyPI, "PyYAML", None, false, "requirements.txt"),
        ];
        let fs = undeclared_imports(&p, &declared, &|m| m == "mylocal", &["os".to_string()]);
        assert_eq!(
            fs.iter().map(|f| f.message.as_str()).collect::<Vec<_>>(),
            ["imports leftpadx, which no manifest declares"]
        );
    }
}
