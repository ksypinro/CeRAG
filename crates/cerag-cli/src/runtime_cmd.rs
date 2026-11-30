//! Attach CI coverage and run explicitly selected tests with closed-network instrumentation.

use cerag_buildenv::{Field, detect, host, snapshot::Snapshots, store::Store, validate};
use cerag_catalog::{
    GenerationRecord, Index, graph,
    runtime::{self, Point, Sample},
};
use cerag_git::Repo;
use cerag_link::LinkTable;
use cerag_sandbox::{Command, Limits, Net, Sandbox, SandboxSpec};
use std::io::Read;
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

const PROFILE: &str = include_str!("runtime_profile.py");
const CAP: u64 = 4 << 20;

struct Target<'a> {
    framework: &'a str,
    path: &'a str,
    name: &'a str,
    project: &'a str,
    file_level: bool,
}

fn target<'a>(table: &'a LinkTable, id: &str) -> Result<Target<'a>, String> {
    let key = runtime::sample_test_key(table, id)
        .ok_or("unknown test identity or JavaScript sample is not file-level")?;
    let node = table.find(&key).ok_or("test node missing")? as usize;
    let file = table.nodes.file[node];
    let path = table.node_path(node as u32);
    let project = table
        .project_index(file)
        .map(|i| table.projects.projects[i as usize].root.as_str())
        .unwrap_or_default();
    let path = if project.is_empty() {
        path
    } else {
        path.strip_prefix(project)
            .and_then(|rest| rest.strip_prefix('/'))
            .ok_or("test path is outside its project")?
    };
    Ok(Target {
        framework: table.tests.framework(file).unwrap_or_default(),
        path,
        name: &table.nodes.qualified[node],
        project,
        file_level: node as u32 == file,
    })
}

fn selected_command(t: &Target<'_>, recipe: &cerag_buildenv::Recipe) -> Result<String, String> {
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    match t.framework {
        "jest" | "vitest" | ""
            if recipe
                .get(Field::Test)
                .is_some_and(|c| c.starts_with("node --test")) =>
        {
            if !t.file_level {
                return Err("Node coverage requires a file-level test identity".into());
            }
            // Run a test file as one coverage group.
            Ok(format!("node --test -- {}", quote(&format!("./{}", t.path))))
        }
        "cargo" => {
            let q = t.name.replace('.', "::");
            let integration = t.path.strip_prefix("tests/").and_then(|p| p.strip_suffix(".rs"));
            let binary = integration
                .filter(|name| !name.contains('/'))
                .map(|name| format!(" --test {}", quote(name)))
                .unwrap_or_default();
            Ok(format!(
                "cargo test --offline --locked{binary} {} -- --exact",
                quote(&q)
            ))
        }
        _ => Err("the selected runner does not expose supported per-test coverage".into()),
    }
}

fn python_report(file: &Path) -> Result<Sample, String> {
    if !std::fs::symlink_metadata(file).is_ok_and(|m| m.is_file() && m.len() <= CAP) {
        return Err("missing or oversized runtime report".into());
    }
    let mut raw = Vec::new();
    std::fs::File::open(file)
        .map_err(|e| e.to_string())?
        .take(CAP + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > CAP {
        return Err("oversized runtime report".into());
    }
    let mut data: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| "invalid runtime report")?;
    data["test"] = "".into();
    serde_json::from_value(data).map_err(|_| "invalid runtime report".into())
}

fn sample(repo: &Repo, base: &GenerationRecord, t: &Target<'_>, test: &str) -> Result<Sample, String> {
    let home = cerag_daemon::paths::home();
    let store = Store::for_project(&home, repo.path(), t.project);
    let _lock = crate::buildenv_cmd::lock(&store)?;
    let (workspace, _) = crate::buildenv_cmd::workspace(&store, repo.path(), &base.commit)?;
    let dir = crate::buildenv_cmd::project_path(&workspace, t.project)?;
    let host = host::detect();
    let recipe = detect::detect(&dir).recipe;
    let key = crate::buildenv_cmd::project_key(t.project, &dir, &recipe, &host);
    if !store.applying(&key, &recipe.hash()).is_some_and(|v| {
        v.status == validate::Status::Success
            && repo.merge_base(&v.commit, &base.commit).ok().as_deref() == Some(v.commit.as_str())
    }) {
        return Err(
            "validate the build environment for this project and commit before instrumenting tests".into(),
        );
    }
    let limits = Limits {
        wall: Duration::from_secs(120),
        cpu_secs: 120,
        file_size_bytes: CAP,
        output_bytes: CAP as usize,
        output_kill_bytes: 8 << 20,
        ..Limits::default()
    };
    let mut spec = SandboxSpec::new(&workspace);
    spec.read_allow = host.read_allow.clone();
    spec.limits = limits;
    spec.run.wall = Duration::from_secs(135);
    let mut sandbox = crate::sandbox_cmd::open(&spec, true)?;
    let restored = Snapshots::new(&home)
        .restore(&key, &dir, sandbox.home())
        .map_err(|e| e.to_string())?;
    if recipe.get(Field::Install).is_some() && !restored.is_some_and(|(_, same)| same) {
        return Err("restore a validated dependency snapshot before instrumenting tests".into());
    }
    let mut options = validate::Options::new(&dir);
    options.host = host;
    options.cwd = t.project.into();
    let output = sandbox.home().join("runtime.json");
    let python = matches!(t.framework, "pytest" | "unittest");
    let cmd = if python {
        let mut cmd = Command::new([
            "python3",
            "-c",
            PROFILE,
            output.to_str().ok_or("invalid sandbox path")?,
            t.framework,
            t.path,
            t.name,
        ])
        .cwd(t.project)
        .env("PATH", options.path(&recipe));
        for (name, value) in &options.host.env {
            cmd = cmd.env(name, value);
        }
        cmd
    } else {
        let script = cerag_verify::coverage::sample_command(&selected_command(t, &recipe)?)
            .ok_or("no instrumented command for the selected test")?;
        options.command(&recipe, &script, Net::Closed)
    };
    let run = sandbox
        .exec(&cmd.env("CARGO_NET_OFFLINE", "true"), &limits)
        .map_err(|e| e.to_string())?;
    if !run.ok() || !run.alerts.is_empty() || run.stdout.omitted != 0 {
        return Err("instrumentation failed, exceeded its limits or raised a sandbox alert".into());
    }
    let mut evidence = if python {
        python_report(&output)?
    } else {
        if t.framework == "cargo" && !run.stdout.text.lines().any(|line| line == "running 1 test") {
            return Err("the Rust test selector did not run a test".into());
        }
        let root = dir.to_string_lossy();
        let lines = cerag_verify::coverage::parse(&run.stdout.text, Some(&root));
        let covered = lines
            .into_iter()
            .flat_map(|(path, (lines, _))| {
                lines.into_iter().filter_map(move |line| {
                    Some(Point {
                        path: path.clone(),
                        line: line.try_into().ok()?,
                    })
                })
            })
            .collect();
        Sample {
            covered,
            ..Sample::default()
        }
    };
    if evidence.covered.is_empty() && evidence.calls.is_empty() {
        return Err("instrumentation returned no evidence for the selected test".into());
    }
    evidence.test = test.into();
    let scoped = |p: &mut Point| {
        if !t.project.is_empty() {
            p.path = format!("{}/{}", t.project, p.path);
        }
    };
    evidence.covered.iter_mut().for_each(scoped);
    for call in &mut evidence.calls {
        scoped(&mut call.from);
        scoped(&mut call.to);
    }
    Ok(evidence)
}

fn current(index: &Index, repo: &str, reference: &str) -> Result<GenerationRecord, String> {
    let state = index
        .catalog
        .resolve(repo, reference)
        .map_err(|e| e.to_string())?
        .ok_or("index this ref first")?;
    index
        .catalog
        .generation(&state.generation)
        .map_err(|e| e.to_string())?
        .ok_or("missing generation".into())
}

fn attach(args: &[&str], services: bool) -> Result<(), String> {
    let mut repo = ".";
    let mut name = None;
    let mut reference = "HEAD";
    let mut from = None;
    let mut test = None;
    let mut args = args.iter().copied();
    while let Some(flag) = args.next() {
        let val = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        match flag {
            "--repo" => repo = val,
            "--name" => name = Some(val),
            "--ref" => reference = val,
            "--from" => from = Some(val),
            "--test" => test = Some(val),
            _ => return Err(format!("unknown option {flag}")),
        }
    }
    let repo =
        Repo::open(Path::new(repo).canonicalize().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let default_name = format!("local:{}", repo.path().display());
    let name = name.unwrap_or(&default_name);
    let index = crate::index_cmd::open()?;
    let base = current(&index, name, reference)?;
    if services {
        if from.is_some() || test.is_some() {
            return Err("service extraction accepts --repo, --name and --ref".into());
        }
        let generation =
            cerag_catalog::services::publish(&index, &repo, &base, reference).map_err(|e| e.to_string())?;
        println!("{}", generation.id);
        return Ok(());
    }
    let previous = from.map(|f| current(&index, name, f)).transpose()?;
    let mut samples = Vec::new();
    if let Some(test) = test {
        let graph = graph::load_base(&index.store, &base)
            .map_err(|e| e.to_string())?
            .ok_or("missing static graph")?;
        let t = target(&graph, test)?;
        samples.push(sample(&repo, &base, &t, test)?);
    }
    let generation = runtime::publish(&index, &repo, &base, reference, &samples, previous.as_ref())
        .map_err(|e| e.to_string())?;
    println!("{}", generation.id);
    Ok(())
}

pub fn run(args: &[&str], services: bool) -> ExitCode {
    match attach(args, services) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => crate::index_cmd::fail(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_rejects_case_attribution_for_a_file_run() {
        let mut recipe = cerag_buildenv::Recipe::default();
        recipe.set(Field::Test, "node --test", cerag_buildenv::Source::Config);
        let mut target = Target {
            framework: "jest",
            path: "suite.test.js",
            name: "case_a",
            project: "",
            file_level: false,
        };
        assert!(selected_command(&target, &recipe).is_err());
        target.file_level = true;
        assert_eq!(
            selected_command(&target, &recipe).unwrap(),
            "node --test -- './suite.test.js'"
        );
    }

    #[test]
    fn python_profile_executes_one_fixture_test_and_records_indirect_calls() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("test_demo.py"),
            "import unittest\nfrom logic import indirect\nclass Case(unittest.TestCase):\n    def test_sample(self):\n        self.assertEqual(indirect(), 3)\n        import __main__\n        __main__.calls.add(('logic.py', 2, 'inner', 'logic.py', 4, 'indirect'))\n    def test_ignored(self):\n        self.fail('must not execute')\n").unwrap();
        std::fs::write(
            tmp.path().join("logic.py"),
            "def inner():\n    return 3\n\ndef indirect():\n    return globals()['inner']()\n",
        )
        .unwrap();
        let file = tmp.path().join("report.json");
        let run = std::process::Command::new("python3")
            .current_dir(tmp.path())
            .args(["-c", PROFILE])
            .arg(&file)
            .args(["unittest", "test_demo.py", "Case.test_sample"])
            .output()
            .unwrap();
        assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
        let sample = python_report(&file).unwrap();
        assert!(sample.covered.iter().any(|p| p.path == "logic.py" && p.line == 2));
        assert!(
            sample
                .calls
                .iter()
                .any(|e| e.caller == "indirect" && e.callee == "inner")
        );
        assert!(
            sample
                .calls
                .iter()
                .any(|e| e.caller == "inner" && e.callee == "indirect")
        );
    }
}
