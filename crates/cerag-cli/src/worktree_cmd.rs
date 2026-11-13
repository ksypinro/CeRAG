//! `cerag watch`, `status`, `snapshot`, `snapshots` and `restore` (BP-10).

use crate::index_cmd::{fail, open, parse_isolation};
use cerag_catalog::{Index, IngestOptions, OverlayOptions, overlay_ref, update_overlay};
use cerag_git::Repo;
use cerag_git::worktree;
use std::path::PathBuf;
use std::process::ExitCode;

struct Args {
    repo: PathBuf,
    name: Option<String>,
    workspace: String,
    message: Option<String>,
    once: bool,
    target: Option<String>,
}

fn parse(args: &[&str], positional_is_target: bool) -> Result<Args, String> {
    let mut a = Args {
        repo: PathBuf::from("."),
        name: None,
        workspace: "default".into(),
        message: None,
        once: false,
        target: None,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut val = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or_else(|| format!("`{arg}` needs a value"))
        };
        match *arg {
            "--repo" => a.repo = PathBuf::from(val()?),
            "--name" => a.name = Some(val()?),
            "--workspace" => a.workspace = val()?,
            "-m" | "--message" => a.message = Some(val()?),
            "--once" => a.once = true,
            s if s.starts_with("--") => return Err(format!("unknown option `{s}`")),
            s if positional_is_target && a.target.is_none() => a.target = Some(s.to_string()),
            s if !positional_is_target => a.repo = PathBuf::from(s),
            s => return Err(format!("unexpected argument `{s}`")),
        }
    }
    Ok(a)
}

fn repo_name(a: &Args) -> Result<String, String> {
    match &a.name {
        Some(n) => Ok(n.clone()),
        None => std::fs::canonicalize(&a.repo)
            .map(|p| format!("local:{}", p.display()))
            .map_err(|e| format!("{}: {e}", a.repo.display())),
    }
}

fn update(repo: &Repo, idx: &Index, name: &str, ws: &str) -> Result<cerag_catalog::OverlayReport, String> {
    let opts = OverlayOptions {
        repo_name: name.to_string(),
        workspace: ws.to_string(),
        isolation: parse_isolation(),
    };
    match update_overlay(repo, &idx.store, &idx.catalog, &opts) {
        Ok(r) => Ok(r),
        Err(e) if e.to_string().contains("no indexed generation") => {
            // Nothing indexed yet: index HEAD, then build the overlay on it.
            eprintln!("cerag: indexing HEAD first");
            let o = IngestOptions {
                repo_name: name.into(),
                rev: "HEAD".into(),
                ref_name: "HEAD".into(),
                config_hash: "cli-defaults".into(),
                isolation: parse_isolation(),
            };
            cerag_catalog::ingest(repo, &idx.store, &idx.catalog, &o).map_err(|e| e.to_string())?;
            update_overlay(repo, &idx.store, &idx.catalog, &opts).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn describe(r: &cerag_catalog::OverlayReport) -> String {
    format!(
        "overlay {} · {} changed, {} deleted · base {} at {}{} · {:.0} ms",
        r.generation.id,
        r.changed,
        r.deleted,
        r.base.id,
        &r.base.commit[..r.base.commit.len().min(12)],
        if r.exact_base {
            " (HEAD)"
        } else {
            " (nearest indexed ancestor of HEAD, plus a computed diff)"
        },
        r.elapsed.as_secs_f64() * 1000.0
    )
}

/// `cerag watch [PATH] [--once] [--workspace W] [--name REPO]`
pub fn watch(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (name, idx) = match (repo_name(&a), open()) {
        (Ok(n), Ok(i)) => (n, i),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    if a.once {
        return match update(&repo, &idx, &name, &a.workspace) {
            Ok(r) => {
                println!("{}", describe(&r));
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        };
    }
    // The watch is registered before the first update, so a save made during it is not missed.
    let initial_error: std::cell::RefCell<Option<String>> = std::cell::RefCell::new(None);
    let ready = || match update(&repo, &idx, &name, &a.workspace) {
        Ok(r) => {
            println!("{}", describe(&r));
            eprintln!("cerag: watching {} (Ctrl-C to stop)", a.repo.display());
        }
        Err(e) => *initial_error.borrow_mut() = Some(e),
    };
    let result = cerag_daemon::watch(&a.repo, cerag_daemon::WatchOptions::default(), ready, |batch| {
        if initial_error.borrow().is_some() {
            return false;
        }
        match update(&repo, &idx, &name, &a.workspace) {
            Ok(r) => println!(
                "{}{}{}",
                describe(&r),
                if batch.head_moved { " · HEAD moved" } else { "" },
                if batch.storm {
                    " · event storm, compared the whole tree"
                } else {
                    ""
                }
            ),
            Err(e) => eprintln!("cerag: overlay update failed: {e}"),
        }
        true
    });
    if let Some(e) = initial_error.into_inner() {
        return fail(e);
    }
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag status [PATH] [--workspace W] [--name REPO]`
pub fn status(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (name, idx) = match (repo_name(&a), open()) {
        (Ok(n), Ok(i)) => (n, i),
        (Err(e), _) | (_, Err(e)) => return fail(e),
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let head = worktree::head(&repo);
    println!("repository  {name}");
    println!("HEAD        {}", head.as_deref().unwrap_or("(no commits)"));
    match idx.catalog.resolve(&name, &overlay_ref(&a.workspace)) {
        Ok(Some(s)) => {
            if let Ok(Some(g)) = idx.catalog.generation(&s.generation) {
                let age = cerag_catalog::catalog::now().saturating_sub(g.created_at_unix);
                let base = g
                    .base
                    .as_deref()
                    .and_then(|b| idx.catalog.generation(b).ok().flatten());
                println!(
                    "overlay     {} · {} changed paths · updated {age} s ago",
                    g.id, g.stats.files
                );
                if let Some(b) = base {
                    let exact = head.as_deref() == Some(b.commit.as_str());
                    println!(
                        "base        {} at {}{}",
                        b.id,
                        &b.commit[..b.commit.len().min(12)],
                        if exact {
                            " (HEAD)"
                        } else {
                            " (ancestor of HEAD plus a computed diff; run `cerag index` to index HEAD)"
                        }
                    );
                    if g.commit != head.clone().unwrap_or_default() {
                        println!(
                            "freshness   stale: HEAD moved since the overlay was built; run `cerag watch --once`"
                        );
                    }
                }
                let layers: Vec<String> = g
                    .layers
                    .iter()
                    .map(|(k, v)| format!("{k}={}", format!("{v:?}").to_lowercase()))
                    .collect();
                println!("layers      {}", layers.join(" "));
            }
        }
        Ok(None) => println!("overlay     none; run `cerag watch` (or `cerag watch --once`)"),
        Err(e) => return fail(e),
    }
    match worktree::snapshots(&repo, &a.workspace) {
        Ok(s) => println!("snapshots   {} in workspace `{}`", s.len(), a.workspace),
        Err(e) => return fail(e),
    }
    ExitCode::SUCCESS
}

fn warn_push_risks(repo: &Repo) {
    if let Ok(risks) = worktree::push_risks(repo) {
        for r in risks {
            eprintln!("cerag: warning: `{r}` would push snapshot refs (refs/cerag/*); snapshots are private");
        }
    }
}

/// `cerag snapshot [PATH] [-m MESSAGE] [--workspace W]`
pub fn snapshot(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    warn_push_risks(&repo);
    match worktree::snapshot(
        &repo,
        &a.workspace,
        a.message.as_deref().unwrap_or("CERAG checkpoint"),
    ) {
        Ok(s) => {
            println!(
                "snapshot {} {} ({} paths differ from HEAD)",
                s.reference, s.commit, s.changed
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag snapshots [PATH] [--workspace W]`
pub fn snapshots(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    match worktree::snapshots(&repo, &a.workspace) {
        Ok(list) => {
            for s in list {
                println!("{:>8}  {}  {}", s.seq, s.commit, s.reference);
            }
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

/// `cerag restore SNAPSHOT [--repo PATH] [--workspace W]`, where SNAPSHOT is a sequence number, a ref or
/// a commit.
pub fn restore(args: &[&str]) -> ExitCode {
    let a = match parse(args, true) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let Some(target) = a.target.clone() else {
        return fail("restore needs a snapshot: a sequence number, ref or commit");
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let target = match target.parse::<u64>() {
        Ok(seq) => match worktree::snapshots(&repo, &a.workspace) {
            Ok(list) => match list.into_iter().find(|s| s.seq == seq) {
                Some(s) => s.commit,
                None => return fail(format!("no snapshot {seq} in workspace `{}`", a.workspace)),
            },
            Err(e) => return fail(e),
        },
        Err(_) => target,
    };
    match worktree::restore(&repo, &a.workspace, &target) {
        Ok(r) => {
            println!(
                "restored {target}: {} files written, {} removed · the previous state is snapshot {} ({})",
                r.written, r.removed, r.safety.seq, r.safety.commit
            );
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}
