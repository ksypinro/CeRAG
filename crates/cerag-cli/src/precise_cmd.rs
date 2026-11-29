//! Local SCIP indexing for committed generations.

use crate::{buildenv_cmd, index_cmd, sandbox_cmd};
use cerag_buildenv::{Field, detect, host, snapshot::Snapshots, store::Store, validate};
use cerag_cas::{SegmentKey, SegmentStore};
use cerag_catalog::precise::{self, Failure, Inputs, ProjectResult};
use cerag_catalog::{GenerationKind, Index, graph, manifest};
use cerag_git::Repo;
use cerag_link::scip::{self, Encoding};
use cerag_sandbox::{Command, ExecResult, Killed, Limits, Sandbox, SandboxSpec};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

const SCIP_CAP: u64 = 128 << 20;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    version: u32,
    indexers: Vec<Indexer>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Indexer {
    language: String,
    executable: PathBuf,
    version: String,
    args: Vec<String>,
    #[serde(default)]
    read_allow: Vec<PathBuf>,
    #[serde(default)]
    path: Vec<PathBuf>,
}

impl Indexer {
    fn name(&self) -> String {
        format!(
            "{} {}",
            self.executable.file_name().unwrap_or_default().to_string_lossy(),
            self.version
        )
    }

    fn cache_identity(&self) -> String {
        blake3::hash(&serde_json::to_vec(self).expect("serializable registry entry"))
            .to_hex()
            .to_string()
    }

    fn usable(&self) -> bool {
        self.executable.is_absolute() && self.executable.is_file()
    }
}

fn grant(path: &Path, home: &Path, repo: &Path, directory_only: bool) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!("registry grants must be absolute: {}", path.display()));
    }
    let path = path
        .canonicalize()
        .map_err(|e| format!("registry grant {}: {e}", path.display()))?;
    if !(path.is_dir() || !directory_only && path.is_file())
        || path.components().count() <= 2
        || home.starts_with(&path)
        || repo.starts_with(&path)
    {
        return Err(format!(
            "registry grant is too broad or has an invalid file type: {}",
            path.display()
        ));
    }
    Ok(path)
}

impl Registry {
    fn read(path: &Path, repo: &Path, home: &Path) -> Result<Self, String> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let entry = parent
            .canonicalize()
            .map_err(|e| e.to_string())?
            .join(path.file_name().ok_or("expected a registry file")?);
        let mut requested = PathBuf::new();
        for part in std::path::absolute(path).map_err(|e| e.to_string())?.components() {
            if part == std::path::Component::ParentDir {
                requested.pop();
            } else {
                requested.push(part);
            }
        }
        let path = entry.canonicalize().map_err(|e| e.to_string())?;
        if requested.starts_with(repo) || entry.starts_with(repo) || path.starts_with(repo) {
            return Err("the precise indexer registry must be outside the repository".into());
        }
        if !std::fs::metadata(&path).is_ok_and(|m| m.is_file()) {
            return Err("the precise indexer registry must be a regular file".into());
        }
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.permissions().mode() & 0o022 != 0 {
            return Err("the precise indexer registry must be writable only by its owner".into());
        }
        let mut registry: Self = serde_json::from_reader(file).map_err(|e| e.to_string())?;
        if registry.version != 1 {
            return Err("unsupported precise indexer registry version".into());
        }
        let mut languages = std::collections::BTreeSet::new();
        for tool in &mut registry.indexers {
            if !matches!(tool.language.as_str(), "rust" | "python" | "js")
                || !languages.insert(&tool.language)
                || tool.version.trim().is_empty()
                || !tool.args.iter().any(|a| a == "{output}")
            {
                return Err("invalid or duplicate precise indexer registry entry".into());
            }
            for path in &mut tool.read_allow {
                *path = grant(path, home, repo, false)?;
            }
            for path in &mut tool.path {
                *path = grant(path, home, repo, true)?;
            }
        }
        Ok(registry)
    }
}

#[derive(Debug, Serialize)]
struct Attempt {
    project: String,
    root: String,
    language: String,
    tool: Option<String>,
    validated: bool,
    cached: bool,
    documents: usize,
    failure: Option<Failure>,
}

#[derive(Debug, Serialize)]
struct Report {
    commit: String,
    generation: String,
    projects: Vec<Attempt>,
    indexer_runs: usize,
    documents_reingested: usize,
    documents_written: usize,
    wall_ms: u128,
}

fn manager_matches(language: &str, manager: Option<&str>) -> bool {
    matches!(
        (language, manager),
        ("rust", Some("cargo"))
            | ("python", Some("pip" | "uv" | "poetry" | "pipenv"))
            | ("js", Some("npm" | "pnpm" | "yarn" | "bun"))
    )
}

fn completed(r: ExecResult) -> Result<ExecResult, Failure> {
    if r.ok() && r.alerts.is_empty() {
        Ok(r)
    } else {
        Err(match (r.killed, r.code) {
            (Some(Killed::Wall), _) => Failure::Timeout,
            (Some(Killed::Output), _) => Failure::InvalidOutput,
            (None, Some(127)) => Failure::Unavailable,
            _ => Failure::Crash,
        })
    }
}

fn read_index(output: &Path) -> Result<scip::Index, Failure> {
    if !std::fs::symlink_metadata(output).is_ok_and(|m| m.is_file() && m.len() <= SCIP_CAP) {
        return Err(Failure::InvalidOutput);
    }
    let file = std::fs::File::open(output).map_err(|_| Failure::InvalidOutput)?;
    let mut bytes = Vec::new();
    file.take(SCIP_CAP + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::InvalidOutput)?;
    if bytes.len() as u64 > SCIP_CAP {
        return Err(Failure::InvalidOutput);
    }
    scip::decode(&bytes).map_err(|_| Failure::InvalidOutput)
}

fn command(
    tool: &Indexer,
    options: &validate::Options,
    recipe: &cerag_buildenv::Recipe,
    args: Vec<String>,
) -> Command {
    let mut paths = tool
        .path
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    paths.push(options.path(recipe));
    let mut command = Command::new(std::iter::once(tool.executable.display().to_string()).chain(args))
        .cwd(&options.cwd)
        .env("PATH", paths.join(":"))
        .env("CARGO_NET_OFFLINE", "true");
    for (name, value) in &options.host.env {
        command = command.env(name, value);
    }
    command
}

struct RunUnit<'a> {
    home: &'a Path,
    repo: &'a Repo,
    index: &'a Index,
    files: &'a BTreeMap<String, manifest::FileRecord>,
    graph: &'a cerag_link::LinkTable,
    inputs: &'a Inputs,
    host: &'a host::Host,
    commit: &'a str,
}

impl RunUnit<'_> {
    fn index(
        &self,
        unit: u32,
        tool: &Indexer,
        projects: &[u32],
        report: &mut Report,
        results: &mut BTreeMap<SegmentKey, ProjectResult>,
    ) {
        let at = report.projects.len();
        for &project in projects {
            let p = &self.graph.projects.projects[project as usize];
            report.projects.push(Attempt {
                project: p.name.clone(),
                root: p.root.clone(),
                language: p.family.name().into(),
                tool: Some(tool.name()),
                validated: false,
                cached: false,
                documents: 0,
                failure: None,
            });
        }
        if let Err(failure) = self.run(unit, tool, projects, report, results, at) {
            for a in report.projects[at..]
                .iter_mut()
                .filter(|a| a.documents == 0 && a.failure.is_none())
            {
                a.failure = Some(failure);
            }
        }
    }

    fn run(
        &self,
        unit: u32,
        tool: &Indexer,
        projects: &[u32],
        report: &mut Report,
        results: &mut BTreeMap<SegmentKey, ProjectResult>,
        at: usize,
    ) -> Result<(), Failure> {
        if !tool.usable() {
            return Err(Failure::Unavailable);
        }
        let project = &self.graph.projects.projects[unit as usize];
        let scope = &project.root;
        let store = Store::for_project(self.home, self.repo.path(), scope);
        let _lock = buildenv_cmd::lock(&store).map_err(|_| Failure::Crash)?;
        let validations = store.all();
        if !validations.iter().any(|v| v.status == validate::Status::Success) {
            return Err(Failure::BuildNotValidated);
        }
        let (workspace, _) =
            buildenv_cmd::workspace(&store, self.repo.path(), self.commit).map_err(|_| Failure::Crash)?;
        let path = buildenv_cmd::project_path(&workspace, scope).map_err(|_| Failure::BuildNotValidated)?;
        let detection = detect::detect(&path);
        let recipe = &detection.recipe;
        if !manager_matches(&tool.language, recipe.package_manager.as_deref()) {
            return Err(Failure::BuildNotValidated);
        }
        if tool.language == "rust"
            && (project.kind == "workspace" || projects.len() > 1)
            && !recipe.get(Field::Test).is_some_and(|test| {
                let mut words = test.split_whitespace();
                words.any(|w| w == "--workspace") && !test.contains("--exclude")
            })
        {
            return Err(Failure::BuildNotValidated);
        }
        let key = buildenv_cmd::project_key(scope, &path, recipe, self.host);
        let recipe_hash = recipe.hash();
        // A validation applies at its commit and descendants with the same build inputs.
        if !validations.iter().rev().any(|v| {
            v.cache_key == key
                && v.recipe_hash == recipe_hash
                && v.status == validate::Status::Success
                && self.repo.merge_base(&v.commit, self.commit).ok().as_deref() == Some(v.commit.as_str())
        }) {
            return Err(Failure::BuildNotValidated);
        }
        for attempt in &mut report.projects[at..] {
            attempt.validated = true;
        }
        let mut misses = Vec::new();
        let cache_identity = tool.cache_identity();
        for (i, &id) in projects.iter().enumerate() {
            let cache = self
                .inputs
                .key(id, &cache_identity, &key)
                .map_err(|_| Failure::Crash)?;
            if let Some(result) = self
                .index
                .store
                .get::<ProjectResult>(&cache)
                .map_err(|_| Failure::Crash)?
                && result
                    .documents
                    .iter()
                    .all(|k| self.index.store.contains(k).unwrap_or(false))
            {
                report.projects[at + i].documents = result.documents.len();
                report.projects[at + i].cached = true;
                results.insert(cache, result);
            } else {
                misses.push((i, id, cache));
            }
        }
        if misses.is_empty() {
            return Ok(());
        }
        let limits = Limits {
            wall: Duration::from_secs(600),
            file_size_bytes: SCIP_CAP,
            output_kill_bytes: 8 << 20,
            output_bytes: 64 << 10,
            ..Limits::default()
        };
        let mut spec = SandboxSpec::new(&workspace);
        spec.read_allow = self.host.read_allow.clone();
        spec.read_allow.extend(tool.read_allow.clone());
        spec.read_allow.extend(tool.path.clone());
        spec.read_allow.push(tool.executable.clone());
        spec.limits = limits;
        spec.run.wall = limits.wall + Duration::from_secs(10);
        let mut sandbox = sandbox_cmd::open(&spec, true).map_err(|_| Failure::Unavailable)?;
        let restored = Snapshots::new(self.home)
            .restore(&key, &path, sandbox.home())
            .map_err(|_| Failure::Crash)?;
        if recipe.get(Field::Install).is_some() && !restored.is_some_and(|(_, same)| same) {
            return Err(Failure::BuildNotValidated);
        }
        let mut options = validate::Options::new(&path);
        options.host = self.host.clone();
        options.cwd = scope.into();
        let version = command(tool, &options, recipe, vec!["--version".into()]);
        let probe = completed(
            sandbox
                .exec(
                    &version,
                    &Limits {
                        wall: Duration::from_secs(10),
                        ..limits
                    },
                )
                .map_err(|_| Failure::Crash)?,
        )?;
        let matches_version = format!("{} {}", probe.stdout.text, probe.stderr.text)
            .split_whitespace()
            .any(|word| word.trim_start_matches('v') == tool.version);
        if !matches_version {
            return Err(Failure::Unavailable);
        }
        // The sandbox's private home is unique per run. A repository cannot preplant the output.
        let output = sandbox.home().join("precise.scip");
        let args: Vec<_> = tool
            .args
            .iter()
            .map(|arg| match arg.as_str() {
                "{output}" => output.display().to_string(),
                "{name}" => project.name.clone(),
                "{version}" => project.version.clone().unwrap_or_else(|| "0.0.0".into()),
                other => other.into(),
            })
            .collect();
        let cmd = command(tool, &options, recipe, args);
        report.indexer_runs += 1;
        completed(sandbox.exec(&cmd, &limits).map_err(|_| Failure::Crash)?)?;
        let raw = read_index(&output)?;
        if !scip::root_matches(&raw.project_root, &path) {
            return Err(Failure::InvalidOutput);
        }
        let fallback = if tool.language == "rust" {
            Encoding::Utf8
        } else {
            Encoding::Utf16
        };
        let mut by_project = BTreeMap::<u32, Vec<scip::Document>>::new();
        for mut doc in raw.documents {
            if doc.encoding == Encoding::Unspecified {
                doc.encoding = fallback;
            }
            cerag_git::check_path(&doc.path).map_err(|_| Failure::InvalidOutput)?;
            let full = if scope.is_empty() {
                doc.path.clone()
            } else {
                format!("{scope}/{}", doc.path)
            };
            if let Some(owner) = self.graph.projects.project_of(&full) {
                by_project.entry(owner).or_default().push(doc);
            }
        }
        for (i, id, cache) in misses {
            let index = scip::Index {
                tool: tool.name(),
                project_root: raw.project_root.clone(),
                documents: by_project.remove(&id).unwrap_or_default(),
            };
            match precise::ingest(self.repo, &self.index.store, &workspace, scope, self.files, index) {
                Ok((result, count)) => {
                    self.index
                        .store
                        .put(&cache, &result)
                        .map_err(|_| Failure::Crash)?;
                    report.projects[at + i].documents = result.documents.len();
                    report.documents_written += count;
                    results.insert(cache, result);
                }
                Err(f) => report.projects[at + i].failure = Some(f),
            }
        }
        Ok(())
    }
}

pub fn attach(repo: &Repo, idx: &Index, name: &str, reference: &str, registry: &Path) -> Result<(), String> {
    let started = Instant::now();
    let top = cerag_git::git_command(Some(repo.path()))
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .map_err(|e| e.to_string())?;
    if !top.status.success() {
        return Err("could not locate the repository root for registry validation".into());
    }
    let top = std::str::from_utf8(&top.stdout)
        .map_err(|e| e.to_string())?
        .trim_end_matches('\n');
    let top = Path::new(top).canonicalize().map_err(|e| e.to_string())?;
    let real_home = std::env::var_os("HOME").ok_or("HOME is not set")?;
    let real_home = Path::new(&real_home).canonicalize().map_err(|e| e.to_string())?;
    let registry = Registry::read(registry, &top, &real_home)?;
    let current = idx
        .catalog
        .resolve(name, reference)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("{name} has no indexed ref {reference}"))?;
    let generation = idx
        .catalog
        .generation(&current.generation)
        .map_err(|e| e.to_string())?
        .ok_or("indexed generation is missing")?;
    if generation.kind != GenerationKind::Base {
        return Err("precise indexing requires a committed generation".into());
    }
    let graph = graph::load_syntactic(&idx.store, &generation)
        .map_err(|e| e.to_string())?
        .ok_or("indexed generation has no syntactic graph")?;
    let files = manifest::files(&idx.store, &generation.root().ok_or("missing manifest root")?)
        .map_err(|e| e.to_string())?
        .into_iter()
        .collect();
    let inputs = Inputs::new(repo, &idx.store, &graph.projects, &files).map_err(|e| e.to_string())?;
    let home = cerag_daemon::paths::home();
    let host = host::detect();
    let mut units = BTreeMap::<(u8, u32), Vec<u32>>::new();
    for (i, p) in graph.projects.projects.iter().enumerate() {
        let Some(order) = precise::family_order(p.family) else {
            continue;
        };
        if p.kind == "workspace" {
            continue;
        }
        let mut unit = i as u32;
        if p.family.name() == "rust" {
            while let Some(parent) = graph.projects.projects[unit as usize].workspace {
                unit = parent;
            }
        }
        units.entry((order, unit)).or_default().push(i as u32);
    }
    let runner = RunUnit {
        home: &home,
        repo,
        index: idx,
        files: &files,
        graph: &graph,
        inputs: &inputs,
        host: &host,
        commit: &generation.commit,
    };
    let mut results = BTreeMap::new();
    let mut report = Report {
        commit: generation.commit.clone(),
        generation: generation.id.clone(),
        projects: Vec::new(),
        indexer_runs: 0,
        documents_reingested: 0,
        documents_written: 0,
        wall_ms: 0,
    };
    for ((_, unit), projects) in units {
        let language = graph.projects.projects[unit as usize].family.name();
        if let Some(tool) = registry.indexers.iter().find(|i| i.language == language) {
            runner.index(unit, tool, &projects, &mut report, &mut results);
        } else {
            for id in projects {
                let p = &graph.projects.projects[id as usize];
                report.projects.push(Attempt {
                    project: p.name.clone(),
                    root: p.root.clone(),
                    language: language.into(),
                    tool: None,
                    validated: false,
                    cached: false,
                    documents: 0,
                    failure: Some(Failure::Unavailable),
                });
            }
        }
    }
    let published = if results.is_empty() {
        Ok(generation)
    } else {
        precise::publish(&idx.store, &idx.catalog, &generation, reference, &results, &files)
    };
    if let Ok(ref g) = published {
        report.generation = g.id.clone();
    }
    report.documents_reingested = report
        .projects
        .iter()
        .filter(|p| !p.cached)
        .map(|p| p.documents)
        .sum();
    report.wall_ms = started.elapsed().as_millis();
    let json = serde_json::to_string(&report).map_err(|e| e.to_string())?;
    println!("{json}");
    let log = Store::new(&home, repo.path());
    std::fs::create_dir_all(log.dir()).map_err(|e| e.to_string())?;
    let mut log = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(log.dir().join("precise.jsonl"))
        .map_err(|e| e.to_string())?;
    log.lock().map_err(|e| e.to_string())?;
    log.write_all(format!("{json}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    published.map(|_| ()).map_err(|e| e.to_string())
}

pub fn graph(argv: &[&str]) -> ExitCode {
    let result = (|| {
        let mut repo = PathBuf::from(".");
        let mut name = None;
        let mut reference = "HEAD";
        let mut registry = None;
        let mut it = argv.iter();
        while let Some(arg) = it.next() {
            let next = it.next().ok_or_else(|| format!("{arg} needs a value"))?;
            match *arg {
                "--repo" => repo = PathBuf::from(next),
                "--name" => name = Some(*next),
                "--ref" => reference = next,
                "--registry" => registry = Some(Path::new(next)),
                other => return Err(format!("unknown option {other}")),
            }
        }
        let registry = registry
            .ok_or("usage: cerag graph precise --registry FILE [--repo DIR] [--name REPO] [--ref REF]")?;
        let repo = repo.canonicalize().map_err(|e| e.to_string())?;
        let repo = Repo::open(repo).map_err(|e| e.to_string())?;
        let default_name = format!("local:{}", repo.path().display());
        attach(
            &repo,
            &index_cmd::open()?,
            name.unwrap_or(&default_name),
            reference,
            registry,
        )
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => index_cmd::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untrusted_registry_and_broad_grants() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let repo = root.join("repo");
        let home = root.join("home");
        let tool_dir = home.join("tool");
        std::fs::create_dir(&repo).unwrap();
        std::fs::create_dir_all(&tool_dir).unwrap();
        let registry = root.join("registry.json");
        let write = |file: &Path, field: &str, path: &Path| {
            let mut tool = serde_json::json!({
                "language": "rust", "executable": "/usr/bin/true", "version": "1",
                "args": ["{output}"]
            });
            tool[field] = serde_json::json!([path]);
            let data = serde_json::json!({"version": 1, "indexers": [tool]});
            std::fs::write(file, data.to_string()).unwrap();
        };
        write(&registry, "path", &tool_dir);
        assert!(Registry::read(&registry, &repo, &home).is_ok());
        let inside = repo.join("registry.json");
        std::os::unix::fs::symlink(&registry, &inside).unwrap();
        let error = |file: &Path| Registry::read(file, &repo, &home).err().unwrap();
        assert!(error(&inside).contains("outside the repository"));
        std::os::unix::fs::symlink(&root, repo.join("linked")).unwrap();
        assert!(error(&repo.join("linked/registry.json")).contains("outside the repository"));
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&home, &alias).unwrap();
        for (field, path) in [("read_allow", Path::new("/")), ("path", alias.as_path())] {
            write(&registry, field, path);
            assert!(error(&registry).contains("too broad"));
        }
        write(&registry, "read_allow", &tool_dir);
        for mode in [0o660, 0o606] {
            std::fs::set_permissions(&registry, std::fs::Permissions::from_mode(mode)).unwrap();
            assert!(error(&registry).contains("writable only by its owner"));
        }
    }
}
