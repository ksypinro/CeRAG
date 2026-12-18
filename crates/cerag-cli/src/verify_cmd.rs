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
                    [--static] [--origin agent|human] [--task TEXT] [--scope-functions F,...] [--review [--reviewer-score judges.json]]
                    [--agent NAME] [--model ID] [--human NAME] [--agent-patch FILE | --all-agent]
                    [--run-id ID] [--generation ID] [--note-commit REV] [--taint FILE]
       cerag verify attest-verify --attestation FILE --patch FILE [--key PEM] [--report FILE]
       cerag verify judges --out DIR [--model ID | --no-model] [--cap USD] [--ledger FILE] [--only NAME]
       cerag verify refeval --out DIR
       cerag verify replay --out DIR [--repo DIR] [--rev REV] [--last N] [--labels FILE] [--registry live|offline] [--from replay.json]
       cerag verify ci-event --run ID --round N --status passed|failed [--pr REF] [--log FILE] [--events FILE]
       cerag verify select --candidate ID=PATCH ... [--repo DIR] [--base REV] [--kind fix|feature|refactor]
                           [--task TEXT] [--scope-functions F,...] [--out FILE] [--registry live|offline]
       cerag verify corpus --out DIR [--reruns N] [--only NAME] [--live]
       cerag verify deps --package ECOSYSTEM:NAME[@VERSION] ... [--internal PREFIX,...]
       cerag verify disposition --fingerprint F --as true_positive|false_positive --by NAME";

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

pub(crate) fn runner() -> Result<SandboxRunner, String> {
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
        ["attest-verify", rest @ ..] => crate::verify_attest::verify(rest),
        ["judges", rest @ ..] => crate::verify_judges::run(rest),
        ["ci-event", rest @ ..] => crate::verify_attest::ci_event(rest),
        ["refeval", rest @ ..] => run_refeval(rest),
        ["replay", rest @ ..] => run_replay(rest),
        ["select", rest @ ..] => run_select(rest),
        _ => run(args),
    };
    match r {
        Ok(c) => c,
        Err(e) => fail(e),
    }
}

/// `cerag verify select` (CHG-097, BP-56): verifies several candidate patches for one task from the same
/// base and chooses one by verification results and the differential vote. Exits 0 with a winner, 1
/// without.
fn run_select(args: &[&str]) -> Result<ExitCode, String> {
    let mut candidates = Vec::new();
    for w in args.windows(2).filter(|w| w[0] == "--candidate") {
        let (id, file) = w[1].split_once('=').ok_or("--candidate takes ID=PATCH_FILE")?;
        let patch = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
        candidates.push(cerag_verify::select::Candidate { id: id.into(), patch });
    }
    if candidates.is_empty() {
        return Err(USAGE.into());
    }
    let kind = match value(args, "--kind").unwrap_or("fix") {
        "fix" => Kind::Fix,
        "feature" => Kind::Feature,
        "refactor" => Kind::Refactor,
        k => return Err(format!("--kind {k}: fix, feature or refactor")),
    };
    let work = scratch("select");
    let input = Input {
        repo: PathBuf::from(value(args, "--repo").unwrap_or(".")),
        base: value(args, "--base").unwrap_or("HEAD").to_string(),
        patch: String::new(),
        kind,
        justification: value(args, "--justification").map(String::from),
        policy: None,
        work: work.clone(),
        deps: Some(deps_policy(args)),
        dispositions: Some(dispositions_file()),
        plan: None,
        task: value(args, "--task").unwrap_or_default().to_string(),
        scope_functions: value(args, "--scope-functions")
            .map(|s| s.split(',').map(String::from).collect())
            .unwrap_or_default(),
        now: None,
        origin: cerag_verify::gates::Origin::Agent,
        only: None,
        inferred_taint: vec![],
    };
    let live;
    let offline = cerag_verify::deps::Offline;
    let registry: &dyn cerag_verify::deps::Registry = match value(args, "--registry").unwrap_or("live") {
        "live" => {
            live = crate::registry_live::Live::new()?;
            &live
        }
        "offline" => &offline,
        r => return Err(format!("--registry {r}: live or offline")),
    };
    let mut runner = runner()?;
    let sel = cerag_verify::select::select(&input, &candidates, &mut runner, registry);
    let _ = std::fs::remove_dir_all(&work);
    let text = serde_json::to_string_pretty(&sel).map_err(|e| e.to_string())?;
    match value(args, "--out") {
        Some(f) => std::fs::write(f, &text).map_err(|e| format!("{f}: {e}"))?,
        None => println!("{text}"),
    }
    for s in &sel.ranked {
        eprintln!(
            "  {}: {:?}, agrees with {}, {} warning(s), {} line(s)",
            s.id, s.verdict, s.agreement, s.warnings, s.changed_lines
        );
    }
    match &sel.winner {
        Some(w) => {
            eprintln!("winner: {w} ({})", sel.reason);
            Ok(ExitCode::SUCCESS)
        }
        None => {
            eprintln!("no winner: {}", sel.reason);
            Ok(ExitCode::from(1))
        }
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
        plan: None,
        task: value(args, "--task").unwrap_or_default().to_string(),
        scope_functions: value(args, "--scope-functions")
            .map(|s| s.split(',').map(String::from).collect())
            .unwrap_or_default(),
        now: None,
        origin: if value(args, "--origin") == Some("human") {
            cerag_verify::gates::Origin::Human
        } else {
            cerag_verify::gates::Origin::Agent
        },
        only: None,
        // `cerag graph infer flows` output: inferred taint flows, shown by G12 for review (GRA-094).
        inferred_taint: match value(args, "--taint") {
            Some(f) => serde_json::from_str(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?)
                .map_err(|e| format!("{f}: {e}"))?,
            None => vec![],
        },
    };
    let live;
    let offline = cerag_verify::deps::Offline;
    let registry: &dyn cerag_verify::deps::Registry = match value(args, "--registry").unwrap_or("live") {
        "live" => {
            live = crate::registry_live::Live::new()?;
            &live
        }
        "offline" => &offline,
        r => return Err(format!("--registry {r}: live or offline")),
    };
    // The independent review model (G12), capped; it may block only with a measured precision.
    let mut reviewer = None;
    if args.contains(&"--review") {
        let ledger = cerag_daemon::paths::home().join("verify").join("spend.jsonl");
        let _ = std::fs::create_dir_all(ledger.parent().unwrap_or(Path::new(".")));
        let limit: f64 = value(args, "--cap")
            .unwrap_or("0.5")
            .parse()
            .map_err(|_| "--cap takes dollars")?;
        let cap = std::sync::Arc::new(
            cerag_models::gateway::SpendCap::new(limit, Some(ledger)).map_err(|e| e.to_string())?,
        );
        reviewer = Some(crate::verify_judges::chat(
            value(args, "--reviewer-model").unwrap_or(crate::verify_judges::MODEL),
            cap,
        )?);
    }
    let reviewer_score = match value(args, "--reviewer-score") {
        Some(f) => {
            let v: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?)
                    .map_err(|e| e.to_string())?;
            // The cases the gates passed: where the reviewer alone would decide.
            serde_json::from_value(v["review"]["where_gates_passed"].clone()).ok()
        }
        None => None,
    };
    let services = cerag_verify::Services {
        registry,
        reviewer_model: reviewer.as_ref().map(|_| {
            value(args, "--reviewer-model")
                .unwrap_or(crate::verify_judges::MODEL)
                .to_string()
        }),
        reviewer: reviewer
            .as_mut()
            .map(|c| c as &mut dyn cerag_verify::judges::Chat),
        reviewer_score,
    };
    let patch_text = input.patch.clone();
    // `--static`: no command runs; only the static gates decide (BP-41's shadow on CERAG itself).
    let mut sandbox;
    let mut static_runner = cerag_verify::runner::StaticRunner;
    let r: &mut dyn cerag_verify::runner::Runner = if args.contains(&"--static") {
        &mut static_runner
    } else {
        sandbox = runner()?;
        &mut sandbox
    };
    let report = cerag_verify::verify_full(&input, r, services)?;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let logs = out.join("logs");
    let _ = std::fs::remove_dir_all(&logs);
    let _ = std::fs::rename(work.join("logs"), &logs);
    let _ = std::fs::remove_dir_all(&work);
    crate::verify_attest::finish(&out, &report, &patch_text, args)?;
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

/// `cerag verify refeval --out DIR`: candidates against reference solutions, in the sandbox
/// (EVAL-074, EVAL-075).
fn run_refeval(args: &[&str]) -> Result<ExitCode, String> {
    let out = PathBuf::from(value(args, "--out").ok_or(USAGE)?);
    let work = scratch("refeval");
    let (rows, s) = cerag_verify::refeval::run(&mut runner()?, &work)?;
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    write(
        &out.join("refeval.json"),
        &serde_json::to_string_pretty(&serde_json::json!({ "summary": s, "candidates": rows }))
            .map_err(|e| e.to_string())?,
    )?;
    let md = cerag_verify::refeval::markdown(&rows, &s);
    write(&out.join("refeval.md"), &md)?;
    print!("{md}");
    Ok(ExitCode::SUCCESS)
}

/// `cerag verify replay`: the verifier over merged history, statically (BP-41: REL-004, SEC-046).
/// Writes every change's blocks, the measures against the labels, and the blocks still to label.
fn run_replay(args: &[&str]) -> Result<ExitCode, String> {
    use cerag_verify::replay;
    let out = PathBuf::from(value(args, "--out").ok_or(USAGE)?);
    let repo = PathBuf::from(value(args, "--repo").unwrap_or("."));
    let last: usize = value(args, "--last")
        .unwrap_or("1000")
        .parse()
        .map_err(|_| "--last takes a number")?;
    let labels = match value(args, "--labels") {
        Some(f) if Path::new(f).exists() => {
            replay::load_labels(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?)
        }
        _ => Vec::new(),
    };
    let live;
    let offline = cerag_verify::deps::Offline;
    let registry: &dyn cerag_verify::deps::Registry = match value(args, "--registry").unwrap_or("live") {
        "live" => {
            live = crate::registry_live::Live::new()?;
            &live
        }
        "offline" => &offline,
        r => return Err(format!("--registry {r}: live or offline")),
    };
    let work = scratch("replay");
    let mut rows: Vec<replay::Replayed> = Vec::new();
    // `--from replay.json`: score an earlier replay against the labels without running it again.
    if let Some(f) = value(args, "--from") {
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?)
                .map_err(|e| e.to_string())?;
        rows = serde_json::from_value(v["changes"].clone()).map_err(|e| format!("{f}: {e}"))?;
    }
    let changes = if rows.is_empty() {
        replay::changes(&repo, value(args, "--rev").unwrap_or("HEAD"), last)?
    } else {
        Vec::new()
    };
    for (i, c) in changes.iter().enumerate() {
        eprintln!(
            "cerag verify replay: {}/{} {} {}",
            i + 1,
            changes.len(),
            &c.commit[..9],
            c.title
        );
        let services = cerag_verify::Services {
            registry,
            reviewer: None,
            reviewer_model: None,
            reviewer_score: None,
        };
        rows.push(replay::replay(
            &repo,
            c,
            &work.join(i.to_string()),
            &mut cerag_verify::runner::StaticRunner,
            services,
        )?);
    }
    let _ = std::fs::remove_dir_all(&work);
    let s = replay::summarise(&rows, &labels);
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    write(
        &out.join("replay.json"),
        &serde_json::to_string_pretty(&serde_json::json!({ "summary": s, "changes": rows }))
            .map_err(|e| e.to_string())?,
    )?;
    let mut todo = String::new();
    for r in &rows {
        for b in &r.blocks {
            if !labels.iter().any(|l| {
                r.change.commit.starts_with(&l.commit)
                    && l.rule == b.rule
                    && l.path == b.path
                    && b.message.starts_with(&l.message)
            }) {
                todo.push_str(&serde_json::json!({ "commit": &r.change.commit[..12], "rule": b.rule, "path": b.path, "label": "", "reason": "", "by": "", "message": b.message }).to_string());
                todo.push('\n');
            }
        }
    }
    write(&out.join("to-label.jsonl"), &todo)?;
    let md = replay::markdown(&rows, &labels, &s);
    write(&out.join("replay.md"), &md)?;
    print!("{}", md.lines().take(30).collect::<Vec<_>>().join("\n"));
    println!();
    Ok(ExitCode::SUCCESS)
}
