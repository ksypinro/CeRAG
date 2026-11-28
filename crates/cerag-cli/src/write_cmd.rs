//! The `write` profile from the command line (BP-42): `cerag mcp --write` serves it with the read
//! tools; `cerag write TOOL JSON` calls one write tool; `cerag write eval` runs the edit-interface
//! evaluation (EVAL-079).
//!
//! Commands run in the local sandbox, with the network closed. After every change a workspace's
//! overlay is updated in the index, so read tools given `ref: worktree/<workspace>` see the edits
//! (CHG-056).

use crate::index_cmd::fail;
use cerag_write::Session;
use cerag_write::evaluation::{self, Behaviour, Format, Scripted};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str =
    "usage: cerag write TOOL [JSON] [--repo DIR]     TOOL: workspace, edit, run, check, propose
       cerag write eval --out DIR [--model scripted:careful|scripted:drift|scripted:stale|scripted]";

/// A write session over `repo`: the sandbox runner, the live registries for `propose`'s dependency
/// gate (package names only, BP-39), and overlay updates.
pub(crate) fn session(repo: &Path) -> Result<Session, String> {
    let repo = repo
        .canonicalize()
        .map_err(|e| format!("{}: {e}", repo.display()))?;
    let home = cerag_daemon::paths::home();
    let runner = crate::verify_cmd::runner()?;
    let name = cerag_tools::engine::RepoTarget::local(&repo)
        .map_err(|e| e.to_string())?
        .name;
    let repository = repo.to_string_lossy().into_owned();
    let s = Session::new(&home, &repo, Box::new(runner))
        .with_write_admission(move || {
            if crate::policy_gate::write_disabled(&home, "local", &repository)? {
                return Err("policy denied by write-disabled".into());
            }
            Ok(())
        })
        .with_overlay(move |m| {
            let idx = crate::index_cmd::open()?;
            let wt = cerag_git::Repo::open(&m.dir).map_err(|e| e.to_string())?;
            cerag_daemon::overlay::update(&wt, &idx, &name, &m.id)?;
            Ok(cerag_catalog::overlay_ref(&m.id))
        });
    Ok(match crate::registry_live::Live::new() {
        Ok(l) => s.with_registry(l),
        Err(_) => s,
    })
}

fn value<'a>(args: &'a [&'a str], name: &str) -> Option<&'a str> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

/// `cerag write …`.
pub fn write(args: &[&str]) -> ExitCode {
    let r = match args {
        ["eval", rest @ ..] => eval(rest),
        [tool, rest @ ..] if !tool.starts_with('-') => call(tool, rest),
        _ => Err(USAGE.to_string()),
    };
    match r {
        Ok(c) => c,
        Err(e) => fail(e),
    }
}

fn call(tool: &str, rest: &[&str]) -> Result<ExitCode, String> {
    let json_arg = rest.iter().find(|a| a.starts_with('{')).copied().unwrap_or("{}");
    let args: Value = serde_json::from_str(json_arg).map_err(|e| format!("arguments: {e}"))?;
    if let Some(id) = value(rest, "--run") {
        let value = crate::run_cmd::external_call(id, tool, args)?;
        println!("{value:#}");
        return Ok(ExitCode::SUCCESS);
    }
    let repo = PathBuf::from(value(rest, "--repo").unwrap_or("."));
    let mut s = session(&repo)?;
    match s.call(tool, &args) {
        Ok(v) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            Ok(ExitCode::SUCCESS)
        }
        Err(f) => {
            eprintln!("{}: {}", f.code, f.message);
            Ok(ExitCode::from(match f.code {
                "invalid_params" | "edit_rejected" => 2,
                "not_found" => 3,
                "refused" => 4,
                _ => 5,
            }))
        }
    }
}

/// `cerag write eval`: edit success per model and format on the fixed edits (EVAL-079). BP-42 runs
/// the scripted models only; a live model plugs in through the same `Chat` interface.
fn eval(rest: &[&str]) -> Result<ExitCode, String> {
    let out = PathBuf::from(value(rest, "--out").ok_or(USAGE)?);
    let which = value(rest, "--model").unwrap_or("scripted");
    let models: Vec<Scripted> = match which {
        "scripted" => vec![
            Scripted(Behaviour::Careful),
            Scripted(Behaviour::Drift),
            Scripted(Behaviour::Stale),
        ],
        "scripted:careful" => vec![Scripted(Behaviour::Careful)],
        "scripted:drift" => vec![Scripted(Behaviour::Drift)],
        "scripted:stale" => vec![Scripted(Behaviour::Stale)],
        m => {
            return Err(format!(
                "--model {m}: BP-42 measures scripted models only (live models are BP-58)"
            ));
        }
    };
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut rows = Vec::new();
    let mut md = String::from(
        "| Model | Format | Attempts | Correct | Rejected (safe) | Wrong (unsafe) | Unparsable | Success |\n|---|---|---|---|---|---|---|---|\n",
    );
    let mut best = Vec::new();
    for mut m in models {
        let name = m.name();
        let attempts = evaluation::run(&mut m, &Format::ALL);
        let scores = evaluation::score(&name, &attempts);
        for s in &scores {
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {:.0}% |\n",
                s.model,
                s.format.name(),
                s.attempts,
                s.correct,
                s.rejected,
                s.wrong,
                s.unparsable,
                s.success * 100.0
            ));
        }
        best.push(json!({"model": name, "best_format": evaluation::best(&scores)}));
        rows.push(json!({"model": name, "scores": scores, "attempts": attempts}));
    }
    md.push_str(&format!(
        "\nBest format per model (highest success, then fewest wrong applications): {}\n",
        best.iter()
            .map(|b| format!(
                "{} → {}",
                b["model"].as_str().unwrap_or(""),
                b["best_format"].as_str().unwrap_or("none")
            ))
            .collect::<Vec<_>>()
            .join("; ")
    ));
    std::fs::write(
        out.join("edit-eval.json"),
        serde_json::to_string_pretty(
            &json!({"cases": evaluation::cases().len(), "models": rows, "best": best}),
        )
        .unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(out.join("edit-eval.md"), &md).map_err(|e| e.to_string())?;
    print!("{md}");
    Ok(ExitCode::SUCCESS)
}
