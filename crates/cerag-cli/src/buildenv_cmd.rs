//! `cerag buildenv …` (BP-35): detect, validate and synthesise build recipes in the sandbox,
//! snapshot validated environments, generate synthetic tasks, and run the environment-setup
//! evaluation.
//!
//! Validation never runs in your checkout: it runs in a scratch clone at the commit, under
//! `$CERAG_HOME/buildenv/<repo>/work`, which the sandbox may change freely.

use crate::index_cmd::fail;
use cerag_buildenv::detect::{self, Detection};
use cerag_buildenv::eval::{self, Outcome};
use cerag_buildenv::faults;
use cerag_buildenv::snapshot::{self, Snapshots};
use cerag_buildenv::store::Store;
use cerag_buildenv::synth::{self, RuleProposer, Synthesis};
use cerag_buildenv::validate::{self, Options, Status, Validation};
use cerag_buildenv::{Field, Recipe, host};
use cerag_sandbox::{Egress, LocalSandbox, SandboxSpec};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cerag buildenv detect [--repo DIR]
       cerag buildenv validate [--repo DIR] [--rev REV] [--project DIR] [--offline] [--loopback] [--synthesize] [--snapshot] [--attempts N]
       cerag buildenv status [--repo DIR]
       cerag buildenv faults [--repo DIR] --out FILE [--procedural N] [--combinations N] [--reverted N] [--seed N] [--loopback]
       cerag buildenv eval --case NAME:LANGUAGE:KIND:DIR ... --out DIR [--offline] [--loopback] [--attempts N]";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

fn num(args: &[&str], name: &str, default: usize) -> Result<usize, String> {
    value(args, name)
        .map(|v| v.parse().map_err(|_| format!("{name} takes a number")))
        .unwrap_or(Ok(default))
}

/// `cerag buildenv …`.
pub fn buildenv(args: &[&str]) -> ExitCode {
    let repo = PathBuf::from(value(args, "--repo").unwrap_or("."));
    let r = match args {
        ["detect", ..] => detect_cmd(&repo),
        ["validate", rest @ ..] => validate_cmd(&repo, rest),
        ["status", ..] => status_cmd(&repo),
        ["faults", rest @ ..] => faults_cmd(&repo, rest),
        ["eval", rest @ ..] => eval_cmd(rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(code) => code,
        Err(e) => fail(e),
    }
}

fn print(v: &impl serde::Serialize) -> Result<(), String> {
    println!("{}", serde_json::to_string_pretty(v).map_err(|e| e.to_string())?);
    Ok(())
}

fn detect_cmd(repo: &Path) -> Result<ExitCode, String> {
    print(&detect::detect(repo))?;
    Ok(ExitCode::SUCCESS)
}

fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let o = cerag_git::git_command(dir)
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
}

fn remove_tree(p: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(p).is_err() {
        return Ok(());
    }
    // Tools leave read-only directories behind.
    let _ = std::process::Command::new("/bin/chmod")
        .args(["-R", "u+w"])
        .arg(p)
        .status();
    std::fs::remove_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))
}

/// Locks the stable path used by a build environment.
pub fn lock(store: &Store) -> Result<std::fs::File, String> {
    std::fs::create_dir_all(store.dir()).map_err(|e| e.to_string())?;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(store.dir().join("work.lock"))
        .map_err(|e| e.to_string())?;
    lock.lock().map_err(|e| e.to_string())?;
    Ok(lock)
}

/// A scratch clone of `repo` at `rev`, at the validation scope's stable path.
pub fn workspace(store: &Store, repo: &Path, rev: &str) -> Result<(PathBuf, String), String> {
    let repo = repo
        .canonicalize()
        .map_err(|e| format!("{}: {e}", repo.display()))?;
    let commit = git(
        Some(&repo),
        &["rev-parse", "--verify", &format!("{rev}^{{commit}}")],
    )?;
    let dir = store.dir().join("work");
    remove_tree(&dir)?;
    std::fs::create_dir_all(store.dir()).map_err(|e| e.to_string())?;
    git(
        None,
        &[
            "clone",
            "--quiet",
            "--local",
            "--no-hardlinks",
            "--no-checkout",
            &repo.display().to_string(),
            &dir.display().to_string(),
        ],
    )?;
    git(
        Some(&dir),
        &[
            "-c",
            "core.autocrlf=false",
            "-c",
            "core.eol=lf",
            "checkout",
            "--quiet",
            "--detach",
            &commit,
        ],
    )?;
    Ok((dir.canonicalize().map_err(|e| e.to_string())?, commit))
}

/// Repository recipes request registry access. Only built-in providers or exact operator-approved
/// hosts can become proxy destinations.
fn approved_registries(registries: &[String], operator: &str) -> Result<Vec<String>, String> {
    use cerag_sandbox::egress::host_name;

    let known: Vec<String> = ["pip", "npm", "cargo", "go", "maven"]
        .into_iter()
        .flat_map(|manager| detect::registries_for(Some(manager)))
        .chain(operator.split(',').filter_map(|host| host_name(host.trim()).ok()))
        .collect();
    registries
        .iter()
        .map(|requested| {
            host_name(requested)
                .ok()
                .filter(|host| known.contains(host))
                .ok_or_else(|| {
                    "repository recipe requests an unapproved registry host (set CERAG_BUILDENV_APPROVED_REGISTRIES or use --offline)".into()
                })
        })
        .collect()
}

fn sandbox(
    ws: &Path,
    host: &host::Host,
    registries: &[String],
    network: bool,
    loopback: bool,
) -> Result<LocalSandbox, String> {
    let mut spec = SandboxSpec::new(ws);
    spec.loopback = loopback;
    spec.read_allow = host.read_allow.clone();
    if network && !registries.is_empty() {
        let operator = std::env::var("CERAG_BUILDENV_APPROVED_REGISTRIES").unwrap_or_default();
        spec.egress = Egress {
            allow: approved_registries(registries, &operator)?,
            ..spec.egress
        };
    }
    spec.run.wall = std::time::Duration::from_secs(4 * 3600);
    spec.run.output_bytes = 64 << 20;
    crate::sandbox_cmd::open(&spec, true)
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    #[test]
    fn repository_recipe_cannot_expand_the_registry_allowlist() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".cerag.yaml"),
            "version: 1\nbuild:\n  network:\n    registries: [packages.fixture.invalid]\n",
        )
        .unwrap();
        let detected = detect::detect(dir.path());
        let requested = &detected.recipe.registries;
        assert_eq!(requested, &["packages.fixture.invalid"]);
        assert!(approved_registries(requested, "").is_err());
        assert!(approved_registries(requested, "*.fixture.invalid").is_err());
        assert_eq!(
            approved_registries(requested, " Packages.Fixture.Invalid. , unused.invalid").unwrap(),
            ["packages.fixture.invalid"]
        );
        assert_eq!(
            approved_registries(&detect::registries_for(Some("cargo")), "").unwrap(),
            ["index.crates.io", "static.crates.io"]
        );
    }
}

fn top_level(ws: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(ws)
        .map(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| n != ".git")
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// What validating a repository did.
#[derive(Debug, serde::Serialize)]
pub struct Run {
    /// Detection.
    pub detection: Detection,
    /// Validation of the detected recipe.
    pub validation: Validation,
    /// Synthesis, when it ran.
    pub synthesis: Option<Synthesis>,
    /// The snapshot key, when one was saved.
    pub snapshot: Option<String>,
}

fn options(ws: &Path, host: &host::Host, network: bool) -> Options {
    let mut o = Options::new(ws);
    o.host = host.clone();
    o.network = network;
    o
}

/// Detects, validates and (optionally) synthesises and snapshots, recording results in the store.
/// `loopback` lets tests serve on localhost (shared with the host on macOS; see `SandboxSpec`).
#[allow(clippy::too_many_arguments)]
pub fn run(
    repo: &Path,
    rev: &str,
    network: bool,
    loopback: bool,
    synthesize: bool,
    snapshot: bool,
    attempts: usize,
) -> Result<Run, String> {
    let home = cerag_daemon::paths::home();
    let host = host::detect();
    let store = Store::new(&home, &repo.canonicalize().map_err(|e| e.to_string())?);
    let _lock = lock(&store)?;
    let snaps = Snapshots::new(&home);
    let (ws, commit) = workspace(&store, repo, rev)?;
    let detection = detect::detect(&ws);
    let key = snapshot::cache_key(&ws, &detection.recipe, &host);
    let mut sb = sandbox(&ws, &host, &detection.recipe.registries, network, loopback)?;
    snaps.restore(&key, &ws, sb.home()).map_err(|e| e.to_string())?;
    let opts = options(&ws, &host, network);
    let validation = validate::validate(&mut sb, &detection.recipe, &commit, &key, &opts);
    store.record(&validation).map_err(|e| e.to_string())?;
    let mut out = Run {
        detection,
        validation,
        synthesis: None,
        snapshot: None,
    };
    let mut good: Option<(Recipe, String)> =
        (out.validation.status == Status::Success).then(|| (out.detection.recipe.clone(), key.clone()));
    let blocked = out.validation.status == Status::Unavailable
        && out
            .validation
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("not installed") || r.contains("services"));
    if good.is_none() && synthesize && !blocked {
        // Start again from a clean clone: the failed validation may have left things behind.
        drop(sb);
        let (ws, _) = workspace(&store, repo, &commit)?;
        let mut hints = out.detection.recipe.clone();
        if hints.registries.is_empty() {
            hints.registries = detect::registries_for(Some(if ws.join("Cargo.toml").exists() {
                "cargo"
            } else if ws.join("package.json").exists() {
                "npm"
            } else {
                "pip"
            }));
        }
        sb = sandbox(&ws, &host, &hints.registries, network, loopback)?;
        let files = top_level(&ws);
        let mut proposer = RuleProposer::new(&ws, &files, &hints);
        let s = synth::synthesize(&mut sb, &mut proposer, &files, &hints, &opts, attempts);
        let skey = snapshot::cache_key(&ws, &s.recipe, &host);
        let v = Validation {
            commit: commit.clone(),
            cache_key: skey.clone(),
            recipe_hash: s.recipe.hash(),
            recipe: s.recipe.clone(),
            status: if s.success {
                Status::Success
            } else {
                Status::Failure
            },
            reason: if s.success {
                Some("synthesised (ING-090)".into())
            } else {
                s.reason.clone().map(|r| format!("synthesis: {r}"))
            },
            steps: Vec::new(),
            tests: s.tests,
            duration_ms: s.attempts.iter().map(|a| a.wall_ms).sum(),
            at: out.validation.at,
        };
        store.record(&v).map_err(|e| e.to_string())?;
        if s.success {
            good = Some((s.recipe.clone(), skey));
        }
        out.synthesis = Some(s);
    }
    if let (true, Some((recipe, k))) = (snapshot, &good) {
        let m = snaps
            .save(k, &ws_of(&home, repo)?, sb.home(), recipe)
            .map_err(|e| e.to_string())?;
        out.snapshot = Some(m.key);
    }
    Ok(out)
}

fn ws_of(home: &Path, repo: &Path) -> Result<PathBuf, String> {
    Store::new(home, &repo.canonicalize().map_err(|e| e.to_string())?)
        .dir()
        .join("work")
        .canonicalize()
        .map_err(|e| e.to_string())
}

/// The project directory in a detached scratch clone.
pub fn project_path(workspace: &Path, scope: &str) -> Result<PathBuf, String> {
    let path = if scope.is_empty() {
        workspace.to_path_buf()
    } else {
        cerag_git::check_path(scope).map_err(|e| format!("invalid project path: {e:?}"))?;
        workspace.join(scope)
    };
    if path.canonicalize().ok().as_deref() != Some(path.as_path()) || !path.is_dir() {
        return Err("project is not a regular directory in the checkout".into());
    }
    Ok(path)
}

/// Environment key that keeps path-bound project snapshots separate.
pub fn project_key(scope: &str, dir: &Path, recipe: &Recipe, host: &host::Host) -> String {
    let key = snapshot::cache_key(dir, recipe, host);
    if scope.is_empty() {
        key
    } else {
        let hash = blake3::hash(format!("{}\0{key}", dir.display()).as_bytes()).to_hex();
        hash[..20].to_string()
    }
}

fn validate_project(repo: &Path, scope: &str, args: &[&str]) -> Result<Run, String> {
    if args.contains(&"--synthesize") {
        return Err("--synthesize currently applies to repository-root builds".into());
    }
    let home = cerag_daemon::paths::home();
    let host = host::detect();
    let store = Store::for_project(&home, repo, scope);
    let _lock = lock(&store)?;
    let (ws, commit) = workspace(&store, repo, value(args, "--rev").unwrap_or("HEAD"))?;
    let dir = project_path(&ws, scope)?;
    let detection = detect::detect(&dir);
    let key = project_key(scope, &dir, &detection.recipe, &host);
    let network = !args.contains(&"--offline");
    let mut sb = sandbox(
        &ws,
        &host,
        &detection.recipe.registries,
        network,
        args.contains(&"--loopback"),
    )?;
    let snaps = Snapshots::new(&home);
    snaps.restore(&key, &dir, sb.home()).map_err(|e| e.to_string())?;
    let mut opts = options(&dir, &host, network);
    opts.cwd = scope.into();
    let validation = validate::validate(&mut sb, &detection.recipe, &commit, &key, &opts);
    let snapshot = if validation.status == Status::Success && args.contains(&"--snapshot") {
        Some(
            snaps
                .save(&key, &dir, sb.home(), &detection.recipe)
                .map_err(|e| e.to_string())?
                .key,
        )
    } else {
        None
    };
    store.record(&validation).map_err(|e| e.to_string())?;
    Ok(Run {
        detection,
        validation,
        synthesis: None,
        snapshot,
    })
}

fn validate_cmd(repo: &Path, args: &[&str]) -> Result<ExitCode, String> {
    let r = if let Some(scope) = value(args, "--project").filter(|s| *s != ".") {
        validate_project(repo, scope, args)?
    } else {
        run(
            repo,
            value(args, "--rev").unwrap_or("HEAD"),
            !args.contains(&"--offline"),
            args.contains(&"--loopback"),
            args.contains(&"--synthesize"),
            args.contains(&"--snapshot"),
            num(args, "--attempts", 12)?,
        )?
    };
    let ok = r.validation.status == Status::Success || r.synthesis.as_ref().is_some_and(|s| s.success);
    print(&r)?;
    Ok(if ok { ExitCode::SUCCESS } else { ExitCode::from(1) })
}

fn status_cmd(repo: &Path) -> Result<ExitCode, String> {
    let home = cerag_daemon::paths::home();
    let s = Store::new(&home, &repo.canonicalize().map_err(|e| e.to_string())?).status(None);
    println!("{}", s.note());
    print(&s)?;
    Ok(ExitCode::SUCCESS)
}

fn faults_cmd(repo: &Path, args: &[&str]) -> Result<ExitCode, String> {
    let out = PathBuf::from(value(args, "--out").ok_or(USAGE)?);
    let home = cerag_daemon::paths::home();
    let host = host::detect();
    let store = Store::new(&home, &repo.canonicalize().map_err(|e| e.to_string())?);
    let v = store
        .all()
        .into_iter()
        .rev()
        .find(|v| v.status == Status::Success)
        .ok_or("no validated recipe: run cerag buildenv validate first")?;
    let _lock = lock(&store)?;
    let (ws, _) = workspace(&store, repo, &v.commit)?;
    let mut sb = sandbox(&ws, &host, &[], false, args.contains(&"--loopback"))?;
    let restored = Snapshots::new(&home)
        .restore(&v.cache_key, &ws, sb.home())
        .map_err(|e| e.to_string())?;
    if !restored.is_some_and(|(_, same)| same) && v.recipe.get(Field::Install).is_some() {
        return Err(
            "no snapshot of the validated environment: run cerag buildenv validate --snapshot first".into(),
        );
    }
    let cfg = faults::Config {
        procedural: num(args, "--procedural", 20)?,
        combinations: num(args, "--combinations", 5)?,
        reverted: num(args, "--reverted", 5)?,
        seed: num(args, "--seed", 1)? as u64,
    };
    let report = faults::generate(&mut sb, &v.recipe, &options(&ws, &host, false), &cfg);
    let mut text = String::new();
    for t in &report.tasks {
        text.push_str(&serde_json::to_string(t).map_err(|e| e.to_string())?);
        text.push('\n');
    }
    std::fs::write(&out, text).map_err(|e| format!("{}: {e}", out.display()))?;
    eprintln!(
        "baseline {:?}; tried {:?}; kept {}; rejected {}",
        report.baseline,
        report.tried,
        report.tasks.len(),
        report.rejected
    );
    Ok(ExitCode::SUCCESS)
}

fn eval_cmd(args: &[&str]) -> Result<ExitCode, String> {
    let out = PathBuf::from(value(args, "--out").ok_or(USAGE)?);
    let network = !args.contains(&"--offline");
    let attempts = num(args, "--attempts", 12)?;
    let cases: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "--case")
        .map(|w| w[1])
        .collect();
    if cases.is_empty() {
        return Err(USAGE.into());
    }
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut outcomes = Vec::new();
    for c in cases {
        let parts: Vec<&str> = c.splitn(4, ':').collect();
        let [name, lang, kind, dir] = parts[..] else {
            return Err(format!("--case {c}: NAME:LANGUAGE:KIND:DIR"));
        };
        eprintln!("cerag buildenv eval: {name}");
        let r = run(
            Path::new(dir),
            "HEAD",
            network,
            args.contains(&"--loopback"),
            true,
            false,
            attempts,
        )?;
        outcomes.push(Outcome::new(name, lang, kind, r.validation, r.synthesis));
    }
    let mut jsonl = String::new();
    for o in &outcomes {
        jsonl.push_str(&serde_json::to_string(o).map_err(|e| e.to_string())?);
        jsonl.push('\n');
    }
    std::fs::write(out.join("outcomes.jsonl"), jsonl).map_err(|e| e.to_string())?;
    std::fs::write(out.join("report.md"), eval::markdown(&outcomes)).map_err(|e| e.to_string())?;
    print!("{}", eval::markdown(&outcomes));
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_validation_snapshot_restores_at_the_precise_project_path() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("state");
        let repo = tmp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        git(Some(&repo), &["init", "-q"]).unwrap();
        std::fs::write(repo.join("source.txt"), "line one\nline two\n").unwrap();
        git(Some(&repo), &["add", "source.txt"]).unwrap();
        git(
            Some(&repo),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=t@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "fixture",
            ],
        )
        .unwrap();
        git(Some(&repo), &["config", "core.autocrlf", "true"]).unwrap();

        let sandbox_home = tmp.path().join("sandbox-home");
        std::fs::create_dir(&sandbox_home).unwrap();
        let store = Store::new(&home, &repo);
        let (ws, _) = workspace(&store, &repo, "HEAD").unwrap();
        assert_eq!(
            std::fs::read(ws.join("source.txt")).unwrap(),
            b"line one\nline two\n"
        );
        std::fs::create_dir(ws.join(".venv")).unwrap();
        std::fs::write(ws.join(".venv/marker"), "installed").unwrap();

        let snaps = Snapshots::new(&home);
        // The root validation command saves dependencies at this same workspace path.
        snaps
            .save(
                "fixture",
                &ws_of(&home, &repo).unwrap(),
                &sandbox_home,
                &Recipe::default(),
            )
            .unwrap();
        let (ws, _) = workspace(&store, &repo, "HEAD").unwrap();
        assert!(!ws.join(".venv").exists());
        let project = project_path(&ws, "").unwrap();
        assert_eq!(project.as_os_str(), ws.as_os_str());
        let (_, same) = snaps
            .restore("fixture", &project, &sandbox_home)
            .unwrap()
            .unwrap();
        assert!(same);
        assert_eq!(
            std::fs::read_to_string(ws.join(".venv/marker")).unwrap(),
            "installed"
        );
    }
}
