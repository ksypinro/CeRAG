//! Manifests, lockfiles, projects and build targets (BP-17).
//!
//! [`analyse`] reads the manifest, lockfile, build, licence and configuration files of a generation
//! and returns its [`ProjectGraph`]:
//!
//! - **Projects** (ING-031, GRA-072): one per manifest directory and ecosystem family. Every file
//!   belongs to at most one project, the one with the longest matching root ([`ProjectGraph::project_of`]).
//!   Roots can be added, renamed or excluded in configuration.
//! - **Dependencies** (ING-030, GRA-070): declared dependencies with their requirement, scope and the
//!   manifest line; resolved versions, registries and integrity hashes from lockfiles; transitive
//!   dependencies from lockfiles; internal project-to-project edges.
//! - **Build targets** (ING-031, GRA-071): libraries, binaries, tests, benchmarks and examples, derived
//!   statically from manifests and layout, and target dependencies where a build file declares them.
//! - **Visibility and layering rules** (GRA-073): TypeScript project references, Java module exports,
//!   import-linter contracts and Bazel visibility.
//! - **Configuration keys** (ING-032) from workflow, container, orchestration, infrastructure and
//!   application configuration files.
//! - **Licences** (CON-040): per project from manifests and licence files.
//!
//! Parsing is static: no build tool runs (GRA-071's commands need the sandbox of BP-36). Every parser is
//! tolerant: a file that does not parse adds a warning and nothing else.

mod bazel;
mod cargo;
mod config;
mod dotnet;
mod go;
mod jvm;
pub mod licence;
mod lock;
mod native;
mod npm;
mod python;
pub mod util;
mod visibility;

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Format version of a [`ProjectGraph`].
pub const PROJECTS_VERSION: u32 = 1;

/// An ecosystem family: projects are unique per directory and family.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Family {
    /// npm, pnpm, Yarn.
    Js,
    /// pip, Poetry, uv, Pipenv.
    Python,
    /// Maven, Gradle.
    Jvm,
    /// Go modules.
    Go,
    /// Cargo.
    Rust,
    /// CMake, Conan, vcpkg.
    Native,
    /// NuGet (.NET projects).
    Dotnet,
    /// Bazel.
    Bazel,
    /// A root set in configuration with no manifest.
    #[default]
    Other,
}

impl Family {
    /// Lower-case name.
    pub fn name(self) -> &'static str {
        match self {
            Family::Js => "js",
            Family::Python => "python",
            Family::Jvm => "jvm",
            Family::Go => "go",
            Family::Rust => "rust",
            Family::Native => "native",
            Family::Dotnet => "dotnet",
            Family::Bazel => "bazel",
            Family::Other => "other",
        }
    }

    /// The family whose projects hold files with this extension.
    pub fn of_path(path: &str) -> Option<Family> {
        let ext = path.rsplit_once('.').map(|(_, e)| e)?;
        Some(match ext {
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "vue" | "svelte" => Family::Js,
            "py" | "pyi" => Family::Python,
            "java" | "kt" | "kts" | "scala" | "groovy" => Family::Jvm,
            "go" => Family::Go,
            "rs" => Family::Rust,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" => Family::Native,
            "cs" | "fs" | "vb" | "csproj" | "fsproj" | "vbproj" => Family::Dotnet,
            "bzl" => Family::Bazel,
            _ => return None,
        })
    }
}

/// Dependency scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DepScope {
    /// Needed at run time.
    Prod,
    /// Development only.
    Dev,
    /// Build scripts and tools.
    Build,
    /// Tests only.
    Test,
    /// Optional or an extra.
    Optional,
    /// Supplied by the consumer (npm peer, Maven `provided`).
    Peer,
}

impl DepScope {
    /// Lower-case name.
    pub fn name(self) -> &'static str {
        match self {
            DepScope::Prod => "prod",
            DepScope::Dev => "dev",
            DepScope::Build => "build",
            DepScope::Test => "test",
            DepScope::Optional => "optional",
            DepScope::Peer => "peer",
        }
    }
}

/// A project: a package, module or workspace (ING-031).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Name, unique within its family where the manifests allow (a Go module path, a Maven
    /// `group:artifact`, an npm or Cargo package name).
    pub name: String,
    /// Family.
    pub family: Family,
    /// Ecosystems whose manifests describe it: `npm`, `pnpm`, `yarn`, `pip`, `poetry`, `uv`,
    /// `pipenv`, `maven`, `gradle`, `go`, `cargo`, `cmake`, `conan`, `vcpkg`, `nuget`, `bazel`, `config`.
    pub ecosystems: Vec<String>,
    /// Root directory, without a trailing slash (empty for the repository root).
    pub root: String,
    /// The manifest that defines it.
    pub manifest: String,
    /// Declared version.
    pub version: Option<String>,
    /// Licence expression (SPDX where recognisable).
    pub licence: Option<String>,
    /// Where the licence comes from: a manifest field or a licence file path.
    pub licence_source: Option<String>,
    /// `package`, `workspace` (a root that only lists members), `module`, or `configured`.
    pub kind: String,
    /// The workspace project that lists it as a member.
    pub workspace: Option<u32>,
    /// Marked private or not published.
    pub private: bool,
}

/// A package version resolved by a lockfile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    /// Family.
    pub family: Family,
    /// Name as the lockfile writes it.
    pub name: String,
    /// Resolved version.
    pub version: String,
    /// Source registry or URL, when the lockfile records one.
    pub registry: Option<String>,
    /// Integrity hash (`sha512-…`, `h1:…`, a checksum).
    pub integrity: Option<String>,
    /// Licence, when the lockfile records it.
    pub licence: Option<String>,
    /// The lockfile.
    pub lockfile: String,
}

/// A dependency of a project (ING-030, GRA-070).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dependency {
    /// The depending project.
    pub project: u32,
    /// Package name as declared.
    pub name: String,
    /// The declared requirement (`^1.2`, `>=2,<3`, `v1.4.0`, a path); empty for transitive ones.
    pub requirement: String,
    /// Resolved version, from a lockfile or an exact declaration.
    pub version: Option<String>,
    /// Scope.
    pub scope: DepScope,
    /// Declared by the project (true) or reached through other packages (false).
    pub direct: bool,
    /// The manifest (or lockfile, for transitive dependencies) and line that declare it.
    pub manifest: String,
    /// 1-based line; 0 when unknown.
    pub line: u32,
    /// The resolved package, an index into [`ProjectGraph::packages`].
    pub package: Option<u32>,
    /// The project it resolves to inside the repository.
    pub internal: Option<u32>,
    /// A local path the declaration names (path, file, workspace or project references).
    #[serde(default)]
    pub path: Option<String>,
}

/// Build target kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    /// A library.
    Library,
    /// An executable.
    Binary,
    /// Tests.
    Test,
    /// Benchmarks.
    Bench,
    /// Examples.
    Example,
    /// Anything else a build file declares.
    Other,
}

impl TargetKind {
    /// Lower-case name.
    pub fn name(self) -> &'static str {
        match self {
            TargetKind::Library => "library",
            TargetKind::Binary => "binary",
            TargetKind::Test => "test",
            TargetKind::Bench => "bench",
            TargetKind::Example => "example",
            TargetKind::Other => "other",
        }
    }
}

/// A build target (ING-031).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildTarget {
    /// The project.
    pub project: u32,
    /// Name (`//pkg:name` for Bazel).
    pub name: String,
    /// Kind.
    pub kind: TargetKind,
    /// Its entry file or source directory.
    pub path: String,
    /// The file that declares it, or the layout convention that implies it (`convention`).
    pub source: String,
    /// The rule or declaration (`[[bin]]`, `add_library`, `go_test`, `src/test/java`).
    pub rule: String,
}

/// A visibility or layering rule (GRA-073).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisibilityRule {
    /// The file that declares it.
    pub source: String,
    /// Its line.
    pub line: u32,
    /// `ts_references`, `java_exports`, `java_requires`, `import_layers`, `import_forbidden`,
    /// `import_independence`, `bazel_visibility`.
    pub kind: String,
    /// What it constrains: a project root, a Java module, a Python package, a Bazel target.
    pub subject: String,
    /// The other side: allowed references, exported packages (with their friends), layers in order,
    /// forbidden modules, visible packages.
    pub targets: Vec<String>,
}

/// A configuration key (ING-032).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigKey {
    /// The configuration file.
    pub file: String,
    /// Its line.
    pub line: u32,
    /// The key (`DATABASE_URL`, `services.web`, `spring.datasource.url`).
    pub key: String,
    /// `env` (an environment variable), `arg`, `service`, `job`, `resource`, `variable`, `output`,
    /// `module`, `setting`.
    pub kind: String,
    /// The schema: `github_actions`, `compose`, `dockerfile`, `dotenv`, `kubernetes`, `terraform`,
    /// `spring`, `dotnet_appsettings`, `gitlab_ci`.
    pub schema: String,
}

/// A configured project root (`projects.roots` in `.cerag.yaml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootOverride {
    /// Directory.
    pub path: String,
    /// Name; empty keeps the manifest's.
    pub name: String,
}

/// What configuration says about projects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overrides {
    /// Extra or renamed roots.
    pub roots: Vec<RootOverride>,
    /// Directories whose manifests do not make projects (their files join the enclosing project).
    pub exclude: Vec<String>,
}

/// Everything known about the projects of one generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectGraph {
    /// [`PROJECTS_VERSION`].
    pub version: u32,
    /// Projects, sorted by root then family.
    pub projects: Vec<Project>,
    /// Packages resolved by lockfiles.
    pub packages: Vec<Package>,
    /// Dependencies, by project.
    pub dependencies: Vec<Dependency>,
    /// Build targets.
    pub targets: Vec<BuildTarget>,
    /// Target-to-target dependencies (Bazel `deps`, CMake `target_link_libraries`), by index.
    pub target_deps: Vec<(u32, u32)>,
    /// Visibility and layering rules.
    pub visibility: Vec<VisibilityRule>,
    /// Configuration keys.
    pub config_keys: Vec<ConfigKey>,
    /// Licence files with the licence they were recognised as (empty when not recognised).
    pub licence_files: Vec<(String, String)>,
    /// Lockfiles read, with their family.
    pub lockfiles: Vec<(String, Family)>,
    /// Files that did not parse or were too large, with why. They contain no file content.
    pub warnings: Vec<String>,
}

/// Lockfiles larger than this are not read.
pub const LOCKFILE_CAP: u64 = 32 << 20;
/// Other files larger than this are not read.
pub const FILE_CAP: u64 = 4 << 20;

fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Whether `path` is a lockfile [`analyse`] reads (size cap [`LOCKFILE_CAP`]).
pub fn is_lockfile(path: &str) -> bool {
    matches!(
        base(path),
        "package-lock.json"
            | "npm-shrinkwrap.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "poetry.lock"
            | "uv.lock"
            | "Pipfile.lock"
            | "Cargo.lock"
            | "go.sum"
            | "gradle.lockfile"
            | "packages.lock.json"
            | "conan.lock"
    )
}

/// Whether [`analyse`] reads `path`.
pub fn is_project_file(path: &str) -> bool {
    let b = base(path);
    let lower = b.to_ascii_lowercase();
    if is_lockfile(path) {
        return true;
    }
    matches!(
        b,
        "package.json"
            | "pnpm-workspace.yaml"
            | "tsconfig.json"
            | "pyproject.toml"
            | "setup.cfg"
            | "setup.py"
            | "Pipfile"
            | ".importlinter"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
            | "libs.versions.toml"
            | "module-info.java"
            | "go.mod"
            | "go.work"
            | "Cargo.toml"
            | "CMakeLists.txt"
            | "conanfile.txt"
            | "conanfile.py"
            | "vcpkg.json"
            | "Directory.Packages.props"
            | "packages.config"
            | "BUILD"
            | "BUILD.bazel"
            | "MODULE.bazel"
            | "WORKSPACE"
            | "WORKSPACE.bazel"
            | ".gitlab-ci.yml"
            | "appsettings.json"
    ) || (b.starts_with("requirements") && b.ends_with(".txt"))
        || path.contains("/requirements/") && b.ends_with(".txt")
        || b.ends_with(".csproj")
        || b.ends_with(".fsproj")
        || b.ends_with(".vbproj")
        || licence::is_licence_file(path)
        || config::is_config_file(path)
        || lower.starts_with("appsettings.") && lower.ends_with(".json")
}

/// The size cap for a project file.
pub fn cap_for(path: &str) -> u64 {
    if is_lockfile(path) { LOCKFILE_CAP } else { FILE_CAP }
}

/// Builds the project graph of a generation. `paths` are all its files; `files` the content of those
/// for which [`is_project_file`] holds (missing ones are skipped).
pub fn analyse(paths: &[String], files: &BTreeMap<String, Vec<u8>>, overrides: &Overrides) -> ProjectGraph {
    let mut b = Builder::new(paths, overrides);
    // Manifests first (they create projects), then lockfiles, then the rest.
    let mut order: Vec<(&String, &Vec<u8>)> = files.iter().collect();
    order.sort_by_key(|(p, _)| {
        let rank = if is_lockfile(p) {
            2
        } else if licence::is_licence_file(p) || config::is_config_file(p) {
            3
        } else if matches!(
            base(p),
            "settings.gradle"
                | "settings.gradle.kts"
                | "libs.versions.toml"
                | "go.work"
                | "pnpm-workspace.yaml"
                | "Directory.Packages.props"
                | "MODULE.bazel"
                | "WORKSPACE"
                | "WORKSPACE.bazel"
        ) {
            0
        } else {
            1
        };
        (rank, p.matches('/').count(), (*p).clone())
    });
    for (path, bytes) in order {
        if b.excluded(util::dir_of(path)) && !licence::is_licence_file(path) && !config::is_config_file(path)
        {
            continue;
        }
        let text = String::from_utf8_lossy(bytes);
        b.file(path, &text);
    }
    b.finish()
}

/// A parsed lockfile before resolution.
#[derive(Debug, Clone, Default)]
pub(crate) struct Lock {
    pub file: String,
    pub family: Family,
    pub ecosystem: &'static str,
    pub packages: Vec<LockPkg>,
    /// Whether packages list their dependencies (so per-project closures can be computed).
    pub graph: bool,
    /// Direct dependencies by member: (member root or name, package names with optional versions).
    pub importers: Vec<(String, Vec<Ref>)>,
}

/// A reference to a package: its name and an exact version or a requirement.
pub(crate) type Ref = (String, Option<String>);

/// One package entry of a lockfile.
#[derive(Debug, Clone, Default)]
pub(crate) struct LockPkg {
    pub name: String,
    pub version: String,
    pub registry: Option<String>,
    pub integrity: Option<String>,
    pub licence: Option<String>,
    pub dev: bool,
    /// Dependencies: names with an optional exact version.
    pub deps: Vec<(String, Option<String>)>,
    /// A workspace member or local path, not a registry package.
    pub internal: bool,
    /// npm: the install path (`node_modules/a`, `packages/x/node_modules/a`).
    pub install_path: String,
    /// Yarn: the `name@requirement` specifiers the entry resolves.
    pub specs: Vec<String>,
    pub line: u32,
}

/// Accumulates what the parsers find.
pub(crate) struct Builder<'a> {
    pub paths: &'a [String],
    pub dirs: BTreeSet<String>,
    pub overrides: &'a Overrides,
    pub g: ProjectGraph,
    by_root: HashMap<(String, Family), u32>,
    pub locks: Vec<Lock>,
    /// Workspace member globs: (workspace project, family, absolute globs).
    pub members: Vec<(u32, Family, Vec<String>)>,
    /// Gradle: included project paths (`:app:core`) to directories.
    pub gradle_includes: BTreeMap<String, String>,
    /// Gradle version catalogue aliases (`libs.foo.bar` written `foo-bar`, `foo.bar`, `foo_bar`) to
    /// `group:artifact` and version.
    pub gradle_catalog: BTreeMap<String, (String, Option<String>)>,
    /// .NET central package versions by directory.
    pub central_versions: BTreeMap<String, BTreeMap<String, String>>,
    /// Target dependencies by name, resolved at the end: (family, from target, to target name).
    pub link_names: Vec<(Family, u32, String)>,
    /// Cargo `[workspace.dependencies]` tables by workspace root.
    pub cargo_workspaces: BTreeMap<String, toml::Table>,
}

impl<'a> Builder<'a> {
    fn new(paths: &'a [String], overrides: &'a Overrides) -> Self {
        let mut dirs = BTreeSet::new();
        dirs.insert(String::new());
        for p in paths {
            let mut d = util::dir_of(p);
            while !d.is_empty() && dirs.insert(d.to_string()) {
                d = util::dir_of(d);
            }
        }
        Self {
            paths,
            dirs,
            overrides,
            g: ProjectGraph {
                version: PROJECTS_VERSION,
                ..ProjectGraph::default()
            },
            by_root: HashMap::new(),
            locks: Vec::new(),
            members: Vec::new(),
            gradle_includes: BTreeMap::new(),
            gradle_catalog: BTreeMap::new(),
            central_versions: BTreeMap::new(),
            link_names: Vec::new(),
            cargo_workspaces: BTreeMap::new(),
        }
    }

    pub fn excluded(&self, dir: &str) -> bool {
        self.overrides
            .exclude
            .iter()
            .map(|e| e.trim_matches('/'))
            .any(|e| dir == e || dir.starts_with(&format!("{e}/")))
    }

    pub fn warn(&mut self, path: &str, why: impl std::fmt::Display) {
        if self.g.warnings.len() < 200 {
            self.g.warnings.push(format!("{path}: {why}"));
        }
    }

    /// The project at `root` of `family`, created with `name` from `manifest` if new. A later
    /// manifest of the same project adds its ecosystem.
    pub fn project(
        &mut self,
        root: &str,
        family: Family,
        ecosystem: &str,
        manifest: &str,
        name: &str,
    ) -> u32 {
        if let Some(&i) = self.by_root.get(&(root.to_string(), family)) {
            let p = &mut self.g.projects[i as usize];
            if !p.ecosystems.iter().any(|e| e == ecosystem) {
                p.ecosystems.push(ecosystem.to_string());
            }
            if p.name.is_empty() && !name.is_empty() {
                p.name = name.to_string();
            }
            return i;
        }
        let i = self.g.projects.len() as u32;
        self.g.projects.push(Project {
            name: name.to_string(),
            family,
            ecosystems: vec![ecosystem.to_string()],
            root: root.to_string(),
            manifest: manifest.to_string(),
            version: None,
            licence: None,
            licence_source: None,
            kind: "package".into(),
            workspace: None,
            private: false,
        });
        self.by_root.insert((root.to_string(), family), i);
        i
    }

    /// The existing project at `root` of `family`.
    pub fn at(&self, root: &str, family: Family) -> Option<u32> {
        self.by_root.get(&(root.to_string(), family)).copied()
    }

    /// Records a declared dependency.
    #[allow(clippy::too_many_arguments)]
    pub fn dep(
        &mut self,
        project: u32,
        name: &str,
        requirement: &str,
        scope: DepScope,
        manifest: &str,
        line: u32,
        path: Option<String>,
    ) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        // One entry per project, name and scope; the first declaration wins.
        if self
            .g
            .dependencies
            .iter()
            .any(|d| d.project == project && d.name == name && d.scope == scope && d.direct)
        {
            return;
        }
        self.g.dependencies.push(Dependency {
            project,
            name: name.to_string(),
            requirement: requirement.trim().to_string(),
            version: None,
            scope,
            direct: true,
            manifest: manifest.to_string(),
            line,
            package: None,
            internal: None,
            path,
        });
    }

    /// Records a build target.
    pub fn target(
        &mut self,
        project: u32,
        name: &str,
        kind: TargetKind,
        path: &str,
        source: &str,
        rule: &str,
    ) -> u32 {
        if let Some(i) = self
            .g
            .targets
            .iter()
            .position(|t| t.project == project && t.name == name && t.kind == kind)
        {
            return i as u32;
        }
        self.g.targets.push(BuildTarget {
            project,
            name: name.to_string(),
            kind,
            path: path.to_string(),
            source: source.to_string(),
            rule: rule.to_string(),
        });
        self.g.targets.len() as u32 - 1
    }

    /// Files under `dir` (recursively).
    pub fn files_under(&self, dir: &str) -> impl Iterator<Item = &'a String> + '_ {
        let prefix = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        self.paths.iter().filter(move |p| p.starts_with(&prefix))
    }

    /// Whether a file exists.
    pub fn has(&self, path: &str) -> bool {
        self.paths.iter().any(|p| p == path)
    }

    fn file(&mut self, path: &str, text: &str) {
        let b = base(path);
        match b {
            "package.json" => npm::manifest(self, path, text),
            "pnpm-workspace.yaml" => npm::pnpm_workspace(self, path, text),
            "package-lock.json" | "npm-shrinkwrap.json" => npm::package_lock(self, path, text),
            "pnpm-lock.yaml" => npm::pnpm_lock(self, path, text),
            "yarn.lock" => npm::yarn_lock(self, path, text),
            "tsconfig.json" => visibility::tsconfig(self, path, text),
            "pyproject.toml" => python::pyproject(self, path, text),
            "setup.cfg" => python::setup_cfg(self, path, text),
            "setup.py" => python::setup_py(self, path, text),
            "Pipfile" => python::pipfile(self, path, text),
            "Pipfile.lock" => python::pipfile_lock(self, path, text),
            "poetry.lock" | "uv.lock" => python::toml_lock(self, path, text),
            ".importlinter" => visibility::importlinter_ini(self, path, text),
            "pom.xml" => jvm::pom(self, path, text),
            "build.gradle" | "build.gradle.kts" => jvm::gradle(self, path, text),
            "settings.gradle" | "settings.gradle.kts" => jvm::gradle_settings(self, path, text),
            "libs.versions.toml" => jvm::version_catalog(self, path, text),
            "gradle.lockfile" => jvm::gradle_lock(self, path, text),
            "module-info.java" => visibility::java_module(self, path, text),
            "go.mod" => go::go_mod(self, path, text),
            "go.work" => go::go_work(self, path, text),
            "go.sum" => go::go_sum(self, path, text),
            "Cargo.toml" => cargo::manifest(self, path, text),
            "Cargo.lock" => cargo::lock(self, path, text),
            "CMakeLists.txt" => native::cmake(self, path, text),
            "conanfile.txt" => native::conan_txt(self, path, text),
            "conanfile.py" => native::conan_py(self, path, text),
            "conan.lock" => native::conan_lock(self, path, text),
            "vcpkg.json" => native::vcpkg(self, path, text),
            "Directory.Packages.props" => dotnet::central(self, path, text),
            "packages.config" => dotnet::packages_config(self, path, text),
            "packages.lock.json" => dotnet::lock(self, path, text),
            "BUILD" | "BUILD.bazel" => bazel::build(self, path, text),
            "MODULE.bazel" => bazel::module(self, path, text),
            "WORKSPACE" | "WORKSPACE.bazel" => bazel::workspace(self, path, text),
            _ if b.ends_with(".csproj") || b.ends_with(".fsproj") || b.ends_with(".vbproj") => {
                dotnet::project(self, path, text)
            }
            _ if b.starts_with("requirements") && b.ends_with(".txt")
                || path.contains("/requirements/") && b.ends_with(".txt") =>
            {
                python::requirements(self, path, text)
            }
            _ if licence::is_licence_file(path) => {
                let l = licence::classify(text).unwrap_or_default();
                self.g.licence_files.push((path.to_string(), l));
            }
            _ if config::is_config_file(path) || b.to_ascii_lowercase().starts_with("appsettings.") => {
                config::extract(self, path, text)
            }
            _ => {}
        }
    }

    fn finish(mut self) -> ProjectGraph {
        self.apply_overrides();
        self.apply_members();
        self.name_unnamed();
        lock::resolve(&mut self);
        self.internal_edges();
        self.target_links();
        self.licences();
        self.sort();
        self.g
    }

    fn apply_overrides(&mut self) {
        for o in self.overrides.roots.clone() {
            let root = o.path.trim_matches('/').to_string();
            let existing: Vec<u32> = (0..self.g.projects.len() as u32)
                .filter(|&i| self.g.projects[i as usize].root == root)
                .collect();
            if existing.is_empty() {
                let name = if o.name.is_empty() {
                    util::base_name(&root).to_string()
                } else {
                    o.name.clone()
                };
                let i = self.project(&root, Family::Other, "config", ".cerag.yaml", &name);
                self.g.projects[i as usize].kind = "configured".into();
            } else if !o.name.is_empty() {
                for i in existing {
                    self.g.projects[i as usize].name = o.name.clone();
                }
            }
        }
    }

    fn apply_members(&mut self) {
        for (ws, fam, globs) in self.members.clone() {
            let set = util::globset(&globs);
            for i in 0..self.g.projects.len() {
                let p = &self.g.projects[i];
                if i as u32 != ws
                    && p.family == fam
                    && p.workspace.is_none()
                    && set.as_ref().is_some_and(|s| s.is_match(&p.root))
                {
                    self.g.projects[i].workspace = Some(ws);
                }
            }
        }
    }

    fn name_unnamed(&mut self) {
        for p in &mut self.g.projects {
            if p.name.is_empty() {
                p.name = if p.root.is_empty() {
                    "root".to_string()
                } else {
                    util::base_name(&p.root).to_string()
                };
            }
        }
    }

    /// Internal dependencies: a declared path that is a project root, or a name another project of the
    /// same family has.
    fn internal_edges(&mut self) {
        let mut by_name: HashMap<(Family, String), Vec<u32>> = HashMap::new();
        for (i, p) in self.g.projects.iter().enumerate() {
            by_name
                .entry((p.family, util::norm_name(p.family, &p.name)))
                .or_default()
                .push(i as u32);
            // Maven and Gradle projects are also known by their artifact alone.
            if let Some((_, a)) = p.name.rsplit_once(':') {
                by_name
                    .entry((p.family, util::norm_name(p.family, a)))
                    .or_default()
                    .push(i as u32);
            }
        }
        let roots: HashMap<(String, Family), u32> = self.by_root.clone();
        for d in &mut self.g.dependencies {
            if !d.direct || d.internal.is_some() {
                continue;
            }
            let fam = self.g.projects[d.project as usize].family;
            // A .NET or other project reference names a file; its directory is the root.
            if let Some(path) = &d.path
                && let Some(&q) = roots
                    .get(&(path.clone(), fam))
                    .or_else(|| roots.get(&(util::dir_of(path).to_string(), fam)))
                && q != d.project
            {
                d.internal = Some(q);
                continue;
            }
            if let Some(qs) = by_name.get(&(fam, util::norm_name(fam, &d.name)))
                && let Some(&q) = qs.iter().find(|&&q| q != d.project)
            {
                d.internal = Some(q);
                d.package = None;
            }
        }
    }

    /// Target dependencies written by name: CMake target names are global; Bazel labels are full.
    fn target_links(&mut self) {
        let mut by_name: HashMap<(Family, &str), u32> = HashMap::new();
        for (i, t) in self.g.targets.iter().enumerate() {
            let fam = self.g.projects[t.project as usize].family;
            by_name.entry((fam, t.name.as_str())).or_insert(i as u32);
        }
        let mut deps: Vec<(u32, u32)> = self
            .link_names
            .iter()
            .filter_map(|(f, from, to)| by_name.get(&(*f, to.as_str())).map(|&t| (*from, t)))
            .filter(|(a, b)| a != b)
            .collect();
        deps.sort_unstable();
        deps.dedup();
        self.g.target_deps = deps;
    }

    fn licences(&mut self) {
        // Licence files by directory: several in one directory (LICENSE-MIT, LICENSE-APACHE) are
        // alternatives.
        let mut by_dir: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
        for (p, l) in &self.g.licence_files {
            if !l.is_empty() {
                by_dir
                    .entry(util::dir_of(p).to_string())
                    .or_default()
                    .push((p.clone(), l.clone()));
            }
        }
        for p in &mut self.g.projects {
            if p.licence.is_some() {
                continue;
            }
            let mut d = p.root.as_str();
            loop {
                if let Some(v) = by_dir.get(d) {
                    let mut ids: Vec<&str> = v.iter().map(|(_, l)| l.as_str()).collect();
                    ids.sort();
                    ids.dedup();
                    p.licence = Some(ids.join(" OR "));
                    p.licence_source = Some(v[0].0.clone());
                    break;
                }
                if d.is_empty() {
                    break;
                }
                d = util::dir_of(d);
            }
        }
    }

    fn sort(&mut self) {
        // Stable order: by root, then family. Indices in other tables are remapped.
        let n = self.g.projects.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by(|&a, &b| {
            let (x, y) = (&self.g.projects[a], &self.g.projects[b]);
            (x.root.as_str(), x.family).cmp(&(y.root.as_str(), y.family))
        });
        let mut new_of = vec![0u32; n];
        for (new, &old) in order.iter().enumerate() {
            new_of[old] = new as u32;
        }
        let mut projects: Vec<Project> = order.iter().map(|&i| self.g.projects[i].clone()).collect();
        for p in &mut projects {
            p.workspace = p.workspace.map(|w| new_of[w as usize]);
        }
        self.g.projects = projects;
        for d in &mut self.g.dependencies {
            d.project = new_of[d.project as usize];
            d.internal = d.internal.map(|q| new_of[q as usize]);
        }
        for t in &mut self.g.targets {
            t.project = new_of[t.project as usize];
        }
        self.g.dependencies.sort_by(|a, b| {
            (
                a.project,
                !a.direct,
                a.scope,
                a.name.as_str(),
                a.version.as_deref(),
            )
                .cmp(&(
                    b.project,
                    !b.direct,
                    b.scope,
                    b.name.as_str(),
                    b.version.as_deref(),
                ))
        });
        self.g.dependencies.dedup_by(|a, b| {
            a.project == b.project
                && a.name == b.name
                && a.scope == b.scope
                && a.direct == b.direct
                && a.version == b.version
        });
        // Targets keep their indices (target_deps refer to them); only their project is remapped.
        self.g.licence_files.sort();
        self.g.config_keys.sort_by(|a, b| {
            (a.file.as_str(), a.line, a.key.as_str()).cmp(&(b.file.as_str(), b.line, b.key.as_str()))
        });
        self.g
            .config_keys
            .dedup_by(|a, b| a.file == b.file && a.key == b.key && a.kind == b.kind);
        self.g
            .visibility
            .sort_by(|a, b| (a.source.as_str(), a.line).cmp(&(b.source.as_str(), b.line)));
        self.g.lockfiles.sort();
    }
}

impl ProjectGraph {
    /// The project a file belongs to: the longest root containing it. Among projects with the same
    /// root, the one whose family matches the file's extension, else the first (GRA-072).
    pub fn project_of(&self, path: &str) -> Option<u32> {
        let fam = Family::of_path(path);
        let mut best: Option<(usize, bool, u32)> = None;
        for (i, p) in self.projects.iter().enumerate() {
            let inside = p.root.is_empty() || path == p.root || path.starts_with(&format!("{}/", p.root));
            if !inside {
                continue;
            }
            let key = (p.root.len(), Some(p.family) == fam, i as u32);
            let better = match best {
                None => true,
                Some((len, m, _)) => key.0 > len || key.0 == len && key.1 && !m,
            };
            if better {
                best = Some(key);
            }
        }
        best.map(|b| b.2)
    }

    /// A project by name or root (`""` or `.` for the repository root). Several projects may share a
    /// name across families; all are returned.
    pub fn find(&self, name_or_root: &str) -> Vec<u32> {
        let q = name_or_root.trim().trim_end_matches('/');
        let q = if q == "." { "" } else { q.trim_start_matches("./") };
        let by_name: Vec<u32> = (0..self.projects.len() as u32)
            .filter(|&i| self.projects[i as usize].name == q)
            .collect();
        if !by_name.is_empty() {
            return by_name;
        }
        (0..self.projects.len() as u32)
            .filter(|&i| self.projects[i as usize].root == q)
            .collect()
    }

    /// Dependencies of a project.
    pub fn deps_of(&self, project: u32) -> impl Iterator<Item = &Dependency> {
        self.dependencies.iter().filter(move |d| d.project == project)
    }

    /// Projects that depend on `project`.
    pub fn dependents_of(&self, project: u32) -> Vec<(u32, &Dependency)> {
        self.dependencies
            .iter()
            .filter(|d| d.internal == Some(project))
            .map(|d| (d.project, d))
            .collect()
    }

    /// The licence of a file: its own SPDX header when the caller has one, else its project's.
    pub fn licence_of(&self, path: &str) -> Option<&str> {
        self.project_of(path)
            .and_then(|p| self.projects[p as usize].licence.as_deref())
    }

    /// Build targets of a project.
    pub fn targets_of(&self, project: u32) -> impl Iterator<Item = (u32, &BuildTarget)> {
        self.targets
            .iter()
            .enumerate()
            .filter(move |(_, t)| t.project == project)
            .map(|(i, t)| (i as u32, t))
    }
}

#[cfg(test)]
mod tests;
