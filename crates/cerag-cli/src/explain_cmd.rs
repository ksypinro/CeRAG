//! `cerag explain file` and `cerag show` (BP-07, ING-012).
//!
//! Both read the generation a ref points at in the local index. `explain file` says what a file is and
//! why: its classes with the rule behind each, the policy that follows, and its secret and Unicode
//! findings by position (never by value). `show` prints content through `ContentView`.

use crate::index_cmd::{fail, open};
use cerag_catalog::{FileMode, Index, Rendered};
use cerag_classify::{ClassSet, RenderOptions};
use cerag_git::Repo;
use std::path::PathBuf;
use std::process::ExitCode;

struct Args {
    file: String,
    repo: PathBuf,
    ref_name: String,
    name: Option<String>,
    lines: Option<(usize, usize)>,
}

fn parse(args: &[&str], allow_lines: bool) -> Result<Args, String> {
    let mut file = None;
    let mut out = Args {
        file: String::new(),
        repo: PathBuf::from("."),
        ref_name: "HEAD".into(),
        name: None,
        lines: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or_else(|| format!("`{a}` needs a value"))
        };
        match *a {
            "--repo" => out.repo = PathBuf::from(value()?),
            "--ref" => out.ref_name = value()?,
            "--name" => out.name = Some(value()?),
            "--lines" if allow_lines => {
                let v = value()?;
                let (x, y) = v.split_once(':').ok_or("--lines takes A:B")?;
                let (x, y) = (
                    x.parse().map_err(|_| "--lines takes A:B")?,
                    y.parse().map_err(|_| "--lines takes A:B")?,
                );
                out.lines = Some((x, y));
            }
            s if s.starts_with("--") => return Err(format!("unknown option `{s}`")),
            s if file.is_none() => file = Some(s.trim_start_matches("./").to_string()),
            s => return Err(format!("unexpected argument `{s}`")),
        }
    }
    out.file = file.ok_or("a file path is required")?;
    Ok(out)
}

fn locate(a: &Args) -> Result<(Index, String, String), String> {
    let repo_name = match &a.name {
        Some(n) => n.clone(),
        None => {
            let abs = std::fs::canonicalize(&a.repo).map_err(|e| format!("{}: {e}", a.repo.display()))?;
            format!("local:{}", abs.display())
        }
    };
    let idx = open()?;
    let state = idx
        .catalog
        .resolve(&repo_name, &a.ref_name)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| {
            format!(
                "{repo_name} has no generation for ref `{}`; run `cerag index` first",
                a.ref_name
            )
        })?;
    Ok((idx, repo_name, state.generation))
}

/// `cerag explain file PATH [--repo DIR] [--ref NAME] [--name REPO]`
pub fn explain(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (idx, _, generation) = match locate(&a) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    let g = match idx.catalog.generation(&generation) {
        Ok(Some(g)) => g,
        Ok(None) => return fail(format!("generation {generation} is missing")),
        Err(e) => return fail(e),
    };
    println!("file        {}", a.file);
    println!(
        "generation  {} (commit {}, ref {})",
        g.id,
        &g.commit[..g.commit.len().min(12)],
        a.ref_name
    );
    let rec = match idx.file(&generation, &a.file) {
        Ok(Some(r)) => r,
        Ok(None) => {
            println!(
                "status      not in this generation: the path does not exist at this commit, or it was skipped as unsafe"
            );
            return ExitCode::FAILURE;
        }
        Err(e) => return fail(e),
    };
    let mode = match rec.mode {
        FileMode::Regular => "regular",
        FileMode::Executable => "executable",
        FileMode::Symlink => "symlink (target recorded, never followed)",
        FileMode::Submodule => "submodule (commit pointer)",
    };
    println!("blob        {} · {} bytes · {mode}", rec.blob_oid, rec.size);
    let classes = ClassSet(rec.class_flags);
    println!("classes     {}", classes.names().join(", "));
    for (class, rule) in &rec.reasons {
        println!("  {class:<15} <- {rule}");
    }
    let p = classes.policy();
    let content = if p.content {
        "readable, redacted"
    } else {
        "withheld"
    };
    println!(
        "policy      lexical {} · graph {} · embeddings {} · results {} · content {content}",
        kebab(&p.lexical),
        kebab(&p.graph),
        if p.embed { "yes" } else { "no" },
        kebab(&p.results)
    );
    match idx.facts(&rec) {
        Ok(Some(f)) => {
            let precision = kebab(&f.precision);
            println!(
                "language    {} (tier {}, {precision}) · {} symbols · {} imports · {} parse errors{}",
                f.language,
                f.tier,
                f.outline.len(),
                f.imports.len(),
                f.parse_status.error_count,
                f.parse_status
                    .incomplete
                    .as_deref()
                    .map(|r| format!(" · incomplete: {r}"))
                    .unwrap_or_default()
            );
        }
        Ok(None) => match &rec.language {
            Some(l) => println!("language    {l} (not parsed)"),
            None => println!("language    none detected (tier 3: lexical only)"),
        },
        Err(e) => return fail(e),
    }
    match idx.scan(&rec) {
        Ok(Some(b)) => {
            let s = &b.scan;
            println!(
                "content     {} · {} lines · longest {} chars{}{}",
                kebab(&s.encoding),
                s.lines,
                s.max_line_len,
                if s.minified { " · minified" } else { "" },
                if s.complete {
                    String::new()
                } else {
                    format!(
                        " · scan incomplete: {}",
                        s.incomplete_reason.as_deref().unwrap_or("?")
                    )
                }
            );
            if let Some(h) = &s.generated_header {
                println!("header      generated marker ({h})");
            }
            println!(
                "secrets     {} findings (values are never shown)",
                s.secrets.len()
            );
            for f in &s.secrets {
                println!("  {}:{}  {}", f.line, f.col, f.rule);
            }
            println!("unicode     {} flagged", s.unicode_total);
            for f in &s.unicode {
                println!("  {}:{}  U+{:04X} {}", f.line, f.col, f.codepoint, f.kind.name());
            }
            if s.unicode.len() < s.unicode_total as usize {
                println!("  ... and {} more", s.unicode_total as usize - s.unicode.len());
            }
        }
        Ok(None) => println!("content     not read"),
        Err(e) => return fail(e),
    }
    ExitCode::SUCCESS
}

fn kebab<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v)
        .ok()
        .and_then(|v| v.as_str().map(String::from))
        .unwrap_or_default()
}

/// `cerag show PATH [--repo DIR] [--ref NAME] [--name REPO] [--lines A:B]`
pub fn show(args: &[&str]) -> ExitCode {
    let a = match parse(args, true) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (idx, _, generation) = match locate(&a) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    let repo = match Repo::open(&a.repo) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    match idx.render(&repo, &generation, &a.file, a.lines, &RenderOptions::default()) {
        Ok(Rendered::Text(t)) => {
            print!("{t}");
            if !t.ends_with('\n') {
                println!();
            }
            ExitCode::SUCCESS
        }
        Ok(Rendered::Withheld(w)) => fail(format!("{}: {w}", a.file)),
        Ok(Rendered::Missing) => fail(format!("{}: not in generation {generation}", a.file)),
        Err(e) => fail(e),
    }
}

/// `cerag outline FILE [--repo DIR] [--ref NAME] [--name REPO]`
pub fn outline(args: &[&str]) -> ExitCode {
    let a = match parse(args, false) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let (idx, _, generation) = match locate(&a) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    let rec = match idx.file(&generation, &a.file) {
        Ok(Some(r)) => r,
        Ok(None) => return fail(format!("{}: not in generation {generation}", a.file)),
        Err(e) => return fail(e),
    };
    let f = match idx.facts(&rec) {
        Ok(Some(f)) => f,
        Ok(None) => {
            return fail(format!(
                "{}: no facts (language {}, not parsed)",
                a.file,
                rec.language.as_deref().unwrap_or("none")
            ));
        }
        Err(e) => return fail(e),
    };
    println!(
        "{} · {} (tier {}, {})",
        a.file,
        f.language,
        f.tier,
        kebab(&f.precision)
    );
    let depth = |s: &cerag_facts::Symbol| {
        let mut d = 0;
        let mut p = s.parent;
        while let Some(i) = p {
            d += 1;
            p = f.outline[i as usize].parent;
        }
        d
    };
    for s in &f.outline {
        println!(
            "{:>5}  {}{} {}  {}",
            f.line_of(s.name_range.start),
            "  ".repeat(depth(s)),
            s.kind.name(),
            s.name,
            s.signature
        );
    }
    for i in &f.imports {
        println!(
            "{:>5}  import {}{}",
            f.line_of(i.range.start),
            i.specifier,
            if i.names.is_empty() {
                String::new()
            } else {
                format!(" ({})", i.names.join(", "))
            }
        );
    }
    ExitCode::SUCCESS
}
