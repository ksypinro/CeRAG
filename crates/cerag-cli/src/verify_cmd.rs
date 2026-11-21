//! `cerag verify` (BP-38): independent verification of a patch, every command in a new sandbox.

use crate::index_cmd::fail;
use cerag_verify::corpus;
use cerag_verify::gates::Input;
use cerag_verify::runner::SandboxRunner;
use cerag_verify::{Kind, Verdict};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "usage: cerag verify --patch FILE [--repo DIR] [--base REV] [--kind fix|feature|refactor]
                    [--justification TEXT] [--out DIR]
       cerag verify corpus --out DIR [--reruns N] [--only NAME]";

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
    };
    let report = cerag_verify::verify(&input, &mut runner()?)?;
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
    let mut results = Vec::new();
    for case in corpus::cases() {
        if only.is_some_and(|o| !case.name.contains(o)) {
            continue;
        }
        eprintln!("cerag verify corpus: {}", case.name);
        results.push(corpus::run_case(&case, &fixtures, &work, &mut r, reruns)?);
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
