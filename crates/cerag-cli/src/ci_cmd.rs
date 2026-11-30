//! Ingest a local CI job and its reports into the local index.

use crate::index_cmd;
use cerag_catalog::ci::{self, Job, REPORT_CAP, Reports, Run, Status, Step, excerpt, reports::Format};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn report_format(flag: &str) -> Option<Format> {
    Some(match flag {
        "junit" => Format::Junit,
        "lcov" | "info" => Format::Lcov,
        "cobertura" => Format::Cobertura,
        "jacoco" => Format::Jacoco,
        "sarif" => Format::Sarif,
        _ => return None,
    })
}

fn directory(path: &Path, files: &mut Vec<(Format, PathBuf)>) -> Result<(), String> {
    for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if !entry.file_type().map_err(|e| e.to_string())?.is_file() {
            continue;
        }
        let path = entry.path();
        let format = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(report_format)
            .or_else(|| path.extension().and_then(|s| s.to_str()).and_then(report_format));
        if let Some(format) = format {
            files.push((format, path));
            if files.len() > REPORT_CAP {
                return Err("too many CI reports".into());
            }
        }
    }
    Ok(())
}

fn add_reports(files: Vec<(Format, PathBuf)>) -> Result<Reports, String> {
    let mut out = Reports::default();
    for (format, path) in files {
        let report = ci::reports::parse(format, &ci::read(&path)?)?;
        out.tests.extend(report.tests);
        out.coverage.extend(report.coverage);
        out.diagnostics.extend(report.diagnostics);
        if out.tests.len() > ci::TEST_CAP
            || out.coverage.len() > 200_000
            || out.diagnostics.len() > ci::TEST_CAP
        {
            return Err("too many CI records".into());
        }
    }
    out.coverage.sort_unstable();
    out.coverage.dedup();
    Ok(out)
}

fn ingest(args: &[&str]) -> Result<(), String> {
    let mut options = std::collections::BTreeMap::new();
    let mut files = Vec::new();
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        let flag = arg
            .strip_prefix("--")
            .ok_or("CI arguments must be named options")?;
        let value = args.next().ok_or_else(|| format!("{arg} needs a value"))?;
        match flag {
            "reports" => directory(Path::new(value), &mut files)?,
            "junit" | "lcov" | "cobertura" | "jacoco" | "sarif" => {
                files.push((
                    report_format(flag).expect("matched report option"),
                    PathBuf::from(value),
                ));
            }
            "repo" | "name" | "commit" | "job" | "status" | "run" | "failing-step" | "log" => {
                if options.insert(flag, value).is_some() {
                    return Err(format!("duplicate option {arg}"));
                }
            }
            _ => return Err(format!("unknown option {arg}")),
        }
        if files.len() > REPORT_CAP {
            return Err("too many CI reports".into());
        }
    }
    let get = |key| options.get(key).copied();
    let required = |key| {
        get(key)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("missing --{key}"))
    };
    let commit = required("commit")?;
    let job_name = required("job")?;
    let status = required("status")?;
    if !Status::NAMES.contains(&status) {
        return Err(format!("--status must be one of {}", Status::NAMES.join(", ")));
    }
    let status = Status::parse(status);
    if get("failing-step").is_some() && status != Status::Failed {
        return Err("--failing-step requires a failed job".into());
    }
    let root = Path::new(get("repo").unwrap_or("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(root).map_err(|e| e.to_string())?;
    let repo_name = get("name")
        .map(String::from)
        .unwrap_or_else(|| format!("local:{}", repo.path().display()));
    let commit = repo.resolve(commit).map_err(|e| e.to_string())?;
    let started_at = cerag_catalog::catalog::now();
    let id = match get("run") {
        Some(run) if !run.is_empty() => format!("local:{run}"),
        Some(_) => return Err("--run must not be empty".into()),
        None => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|e| e.to_string())?;
            format!("local:{}-{}", now.as_nanos(), std::process::id())
        }
    };
    let failure = get("log")
        .map(|file| ci::read(Path::new(file)).map(|raw| excerpt(&raw, &id)))
        .transpose()?;
    let steps = get("failing-step")
        .map(|step| Step {
            name: step.into(),
            status: Status::Failed,
        })
        .into_iter()
        .collect();
    let job = Job {
        run: Run {
            id: id.clone(),
            commit,
            started_at,
        },
        id: job_name.into(),
        name: job_name.into(),
        status,
        steps,
        failure,
    };
    files.sort_by(|a, b| a.1.cmp(&b.1));
    let reports = add_reports(files)?;
    let index = index_cmd::open()?;
    index
        .catalog
        .put_ci_job(&repo_name, job, &reports)
        .map_err(|e| e.to_string())?;
    println!(
        "Stored CI job with {} tests, {} covered lines and {} diagnostics.",
        reports.tests.len(),
        reports.coverage.len(),
        reports.diagnostics.len()
    );
    Ok(())
}

fn sync(args: &[&str]) -> Result<(), String> {
    let mut params = std::collections::BTreeMap::new();
    let mut args = args.iter().copied();
    while let Some(flag) = args.next() {
        if !matches!(
            flag,
            "--from" | "--commit" | "--repo" | "--name" | "--api" | "--token-env"
        ) {
            return Err(format!("unknown option {flag}"));
        }
        let value = args.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if params.insert(flag, value).is_some() {
            return Err(format!("duplicate option {flag}"));
        }
    }
    let get = |k| params.get(k).copied();
    let from = cerag_connectors::RepoName::parse(get("--from").ok_or("missing --from")?)
        .ok_or("expected --from HOST/OWNER/NAME")?;
    let path = Path::new(get("--repo").unwrap_or("."))
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(path).map_err(|e| e.to_string())?;
    let commit = repo
        .resolve(get("--commit").ok_or("missing --commit")?)
        .map_err(|e| e.to_string())?;
    let name = get("--name")
        .map(String::from)
        .unwrap_or_else(|| format!("local:{}", repo.path().display()));
    let connector =
        crate::issues_cmd::connector(&from, get("--api"), get("--token-env")).map_err(|e| e.to_string())?;
    let jobs = connector.ci_jobs(&from, &commit).map_err(|e| e.to_string())?;
    let count = jobs.len();
    let index = index_cmd::open()?;
    for job in jobs {
        index
            .catalog
            .put_ci_metadata(&name, job)
            .map_err(|e| e.to_string())?;
    }
    println!("Stored CI metadata for {count} jobs.");
    Ok(())
}

pub fn run(args: &[&str]) -> ExitCode {
    match args {
        ["ingest", rest @ ..] => match ingest(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => index_cmd::fail(e),
        },
        ["sync", rest @ ..] => match sync(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => index_cmd::fail(e),
        },
        _ => index_cmd::fail(
            "usage: cerag ci ingest --commit SHA --job NAME --status STATUS [--junit FILE] [--lcov FILE] [--reports DIR]",
        ),
    }
}
