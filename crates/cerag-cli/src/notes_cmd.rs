//! `cerag notes …` (CTX-073, SEC-088, BP-34): evidence-linked memory notes for a repository, written
//! and reviewed by authorised people (`CERAG_NOTE_AUTHORS` or `$CERAG_HOME/notes/authors`).

use crate::eval_cmd::{need, value};
use crate::index_cmd::fail;
use cerag_tools::CallContext;
use cerag_tools::notes::{Kind, Notes, State};
use cerag_tools::tools::Profile;
use std::path::Path;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag notes add --kind convention|pitfall|lesson --text TEXT --cite CITATION [--cite …] --author NAME [--repo DIR]
       cerag notes review ID --by NAME [--repo DIR]
       cerag notes retire ID --by NAME [--repo DIR]
       cerag notes list [--repo DIR]
       cerag notes log [--repo DIR]";

/// `cerag notes …`.
pub fn notes(args: &[&str]) -> ExitCode {
    let r = (|| -> Result<(), String> {
        let repo = Path::new(value(args, "--repo").unwrap_or("."));
        let api = crate::tools_cmd::local_api(repo, None, Profile::Full, false)?;
        let engine = &api.engine;
        let name = engine
            .repos
            .first()
            .map(|t| t.name.clone())
            .ok_or("no repository")?;
        let notes = Notes::for_repo(&engine.notes_home, &name);
        let ctx = CallContext::default();
        match args {
            ["add", rest @ ..] => {
                let kind = match need(rest, "--kind")? {
                    "convention" => Kind::Convention,
                    "pitfall" => Kind::Pitfall,
                    "lesson" => Kind::Lesson,
                    k => return Err(format!("--kind {k}: convention, pitfall or lesson")),
                };
                let cites: Vec<String> = rest
                    .windows(2)
                    .filter(|w| w[0] == "--cite")
                    .map(|w| w[1].to_string())
                    .collect();
                let n = notes
                    .add_by_person(
                        engine,
                        &ctx,
                        kind,
                        need(rest, "--text")?,
                        &cites,
                        need(rest, "--author")?,
                    )
                    .map_err(|e| e.to_string())?;
                println!(
                    "{} added; it is served once someone other than {} reviews it",
                    n.id, n.author
                );
            }
            ["review", id, rest @ ..] => {
                notes.review(id, need(rest, "--by")?).map_err(|e| e.to_string())?;
                println!("{id} reviewed");
            }
            ["retire", id, rest @ ..] => {
                notes.retire(id, need(rest, "--by")?).map_err(|e| e.to_string())?;
                println!("{id} retired");
            }
            ["list", ..] => {
                for n in notes.all() {
                    let state = match Notes::state(engine, &ctx, &n) {
                        State::Active => "active",
                        State::Unreviewed => "unreviewed",
                        State::Expired => "expired (its evidence changed)",
                        State::Retired => "retired",
                    };
                    println!("{}  {:?}  {state}  by {}\n    {}", n.id, n.kind, n.author, n.text);
                    for e in &n.evidence {
                        println!("    cites {}", e.citation);
                    }
                }
            }
            ["log", ..] => {
                for l in notes.history() {
                    println!("{l}");
                }
            }
            _ => return Err(USAGE.into()),
        }
        Ok(())
    })();
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}

/// `cerag context-files [--repo DIR] [--ref REF]`: the repository's agent context files and whether
/// each would load for a change task under the policy in `$CERAG_HOME/context-files.json` (ING-097,
/// SEC-012).
pub fn context_files(args: &[&str]) -> ExitCode {
    let r = (|| -> Result<(), String> {
        let repo = Path::new(value(args, "--repo").unwrap_or("."));
        let api = crate::tools_cmd::local_api(repo, None, Profile::Full, false)?;
        let engine = &api.engine;
        let r = value(args, "--ref").unwrap_or("HEAD");
        let files = cerag_tools::context_files::inventory(
            engine,
            &CallContext::default(),
            None,
            r,
            &engine.context_files,
        )?;
        if files.is_empty() {
            println!("no agent context files at {r}");
        }
        for f in files {
            println!(
                "{}  {} bytes  last by {}  {}{}\n    {}",
                f.path,
                f.size,
                f.last_author.as_deref().unwrap_or("?"),
                if f.protected {
                    "protected ref"
                } else {
                    "unprotected ref"
                },
                if f.unicode_hazard { "  unicode hazard" } else { "" },
                match &f.loads {
                    Ok(()) => "loads for change tasks, as convention data".to_string(),
                    Err(why) => format!("not loaded: {why}"),
                }
            );
        }
        Ok(())
    })();
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e),
    }
}
