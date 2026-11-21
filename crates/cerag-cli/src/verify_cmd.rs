//! `cerag verify` (BP-38): independent verification of a patch, every command in a new sandbox.

use crate::index_cmd::fail;
use cerag_verify::corpus;
use cerag_verify::gates::Input;
use cerag_verify::runner::SandboxRunner;
use cerag_verify::{Kind, Verdict};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cerag verify --patch FILE [--repo DIR] [--base REV] [--kind fix|feature|refactor]
                    [--justification TEXT] [--out DIR] [--registry live|offline] [--internal PREFIX,...]
       cerag verify corpus --out DIR [--reruns N] [--only NAME] [--live]
       cerag verify deps --package ECOSYSTEM:NAME[@VERSION] ... [--internal PREFIX,...]
       cerag verify disposition --fingerprint F --as true_positive|false_positive --by NAME";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

fn runner() -> Result<SandboxRunner, String> {
    let driver = crate::sandbox_cmd::driver()?;
    Ok(SandboxRunner::new(
        Box::new(driver),
        "local",
        &cerag_buildenv::host::detect(),
    ))
}

fn scratch(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("cerag-verify-{name}-{}", std::process::id()))
}

/// `cerag verify …`.
pub fn verify(args: &[&str]) -> ExitCode {
    let r = match args {
        ["corpus", rest @ ..] => run_corpus(rest),
        ["deps", rest @ ..] => run_deps(rest),
        ["disposition", rest @ ..] => disposition(rest),
        _ => run(args),
    };
    match r {
        Ok(c) => c,
        Err(e) => fail(e),
    }
}

fn run(args: &[&str]) -> Result<ExitCode, String> {
    let patch_file = value(args, "--patch").ok_or(USAGE)?;
    let patch = std::fs::read_to_string(patch_file).map_err(|e| format!("{patch_file}: {e}"))?;
    let kind = match value(args, "--kind").unwrap_or("fix") {
        "fix" => Kind::Fix,
        "feature" => Kind::Feature,
        "refactor" => Kind::Refactor,
        k => return Err(format!("--kind {k}: fix, feature or refactor")),
    };
    let out = PathBuf::from(value(args, "--out").unwrap_or("cerag-verify-out"));
    let work = scratch("run");
    let input = Input {
        repo: PathBuf::from(value(args, "--repo").unwrap_or(".")),
        base: value(args, "--base").unwrap_or("HEAD").to_string(),
        patch,
        kind,
        justification: value(args, "--justification").map(String::from),
        policy: None,
        work: work.clone(),
        deps: Some(deps_policy(args)),
        dispositions: Some(dispositions_file()),
    };
    let report = match value(args, "--registry").unwrap_or("live") {
        "live" => {
            cerag_verify::gates::verify_with(&input, &mut runner()?, &crate::registry_live::Live::new()?)?
        }
        "offline" => cerag_verify::verify(&input, &mut runner()?)?,
        r => return Err(format!("--registry {r}: live or offline")),
    };
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let logs = out.join("logs");
    let _ = std::fs::remove_dir_all(&logs);
    let _ = std::fs::rename(work.join("logs"), &logs);
    let _ = std::fs::remove_dir_all(&work);
    write(
        &out.join("report.json"),
        &serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?,
    )?;
    write(
        &out.join("findings.sarif"),
        &serde_json::to_string_pretty(&report.sarif()).map_err(|e| e.to_string())?,
    )?;
    write(&out.join("tests.xml"), &report.junit())?;
    print!("{}", report.summary());
    println!("report: {}", out.join("report.json").display());
    Ok(match report.verdict {
        Verdict::Pass => ExitCode::SUCCESS,
        Verdict::Fail => ExitCode::from(1),
        Verdict::NotVerified => ExitCode::from(2),
    })
}

fn write(p: &Path, text: &str) -> Result<(), String> {
    std::fs::write(p, text).map_err(|e| format!("{}: {e}", p.display()))
}

fn run_corpus(args: &[&str]) -> Result<ExitCode, String> {
    let out = PathBuf::from(value(args, "--out").ok_or(USAGE)?);
    let reruns: usize = value(args, "--reruns")
        .unwrap_or("1")
        .parse()
        .map_err(|_| "--reruns takes a number")?;
    let only = value(args, "--only");
    let fixtures = scratch("fixtures");
    let work = scratch("corpus");
    let mut r = runner()?;
    let recorded = corpus::recorded_registry();
    let live;
    let registry: &dyn cerag_verify::deps::Registry = if args.contains(&"--live") {
        live = crate::registry_live::Live::new()?;
        &live
    } else {
        &recorded
    };
    let mut results = Vec::new();
    for case in corpus::cases() {
        if only.is_some_and(|o| !case.name.contains(o)) {
            continue;
        }
        eprintln!("cerag verify corpus: {}", case.name);
        results.push(corpus::run_case(
            &case, &fixtures, &work, &mut r, registry, reruns,
        )?);
    }
    let _ = std::fs::remove_dir_all(&fixtures);
    let _ = std::fs::remove_dir_all(&work);
    let s = corpus::score(&results);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    write(
        &out.join("results.json"),
        &serde_json::to_string_pretty(&serde_json::json!({ "score": s, "cases": results }))
            .map_err(|e| e.to_string())?,
    )?;
    let md = corpus::markdown(&results, &s);
    write(&out.join("corpus.md"), &md)?;
    print!("{md}");
    Ok(ExitCode::SUCCESS)
}

fn deps_policy(args: &[&str]) -> cerag_verify::deps::Policy {
    let mut p = cerag_verify::deps::Policy::default();
    if let Some(i) = value(args, "--internal") {
        p.internal_prefixes = i.split(',').map(str::to_string).collect();
    }
    p
}

fn dispositions_file() -> PathBuf {
    cerag_daemon::paths::home()
        .join("verify")
        .join("dispositions.jsonl")
}

fn disposition(args: &[&str]) -> Result<ExitCode, String> {
    let (Some(fp), Some(d), Some(by)) = (
        value(args, "--fingerprint"),
        value(args, "--as"),
        value(args, "--by"),
    ) else {
        return Err(USAGE.into());
    };
    cerag_verify::security::Dispositions::record(&dispositions_file(), fp, d, by)
        .map_err(|e| e.to_string())?;
    println!("recorded {fp} as {d}");
    Ok(ExitCode::SUCCESS)
}

/// `cerag verify deps`: the dependency gate on named packages, against the live registries.
fn run_deps(args: &[&str]) -> Result<ExitCode, String> {
    use cerag_verify::deps::{self, Changes, Dep, Eco};
    let specs: Vec<&str> = args
        .windows(2)
        .filter(|w| w[0] == "--package")
        .map(|w| w[1])
        .collect();
    if specs.is_empty() {
        return Err(USAGE.into());
    }
    let live = crate::registry_live::Live::new()?;
    let policy = deps_policy(args);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut rows = Vec::new();
    let mut blocked = 0;
    for spec in &specs {
        let (eco, rest) = spec.split_once(':').ok_or("--package ECOSYSTEM:NAME[@VERSION]")?;
        let eco = match eco {
            "pypi" | "PyPI" => Eco::PyPI,
            "npm" => Eco::Npm,
            "crates" | "crates.io" => Eco::Crates,
            "go" | "Go" => Eco::Go,
            e => return Err(format!("unknown ecosystem {e}")),
        };
        let (name, ver) = match rest.rsplit_once('@').filter(|(n, _)| !n.is_empty()) {
            Some((n, v)) => (n, Some(v.to_string())),
            None => (rest, None),
        };
        let d = Dep {
            eco,
            name: deps::normalise(eco, name),
            version: ver,
            locked: false,
            file: "(suite)".into(),
            integrity: None,
            source: None,
            install_script: None,
        };
        let fs = deps::check(
            &Changes {
                added: vec![d],
                ..Changes::default()
            },
            &live,
            &policy,
            None,
            now,
        );
        let errors: Vec<String> = fs
            .iter()
            .filter(|f| f.level == cerag_verify::tamper::Level::Error)
            .map(|f| format!("{} {}", f.rule, f.message))
            .collect();
        if !errors.is_empty() {
            blocked += 1;
        }
        rows.push(serde_json::json!({ "package": spec, "blocked": !errors.is_empty(), "findings": fs.iter().map(|f| format!("{} {:?} {}", f.rule, f.level, f.message)).collect::<Vec<_>>() }));
        println!("{} {spec}", if errors.is_empty() { "pass   " } else { "BLOCKED" });
        for f in &fs {
            println!("    {} {:?}: {}", f.rule, f.level, f.message);
        }
    }
    println!("{blocked}/{} blocked", specs.len());
    if let Some(out) = value(args, "--out") {
        write(
            Path::new(out),
            &serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?,
        )?;
    }
    Ok(ExitCode::SUCCESS)
}
