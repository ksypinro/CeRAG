//! `cerag graph`: inspect the syntactic graph of a generation (BP-14). Agent-facing graph tools
//! (`references` and the rest) arrive with BP-15; this command is for people and tests.

use crate::index_cmd::{fail, open};
use cerag_catalog::{graph, overlay_ref};
use cerag_link::traverse::{self, Limits};
use cerag_link::{LinkTable, Tier};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag graph stats|show|refs|callers|callees|supers|subs|path|unresolved|cycles \
[NAME [NAME]] [--repo DIR] [--name REPO] [--ref REF] [--depth N] [--min-tier resolved|candidate] [--limit N]";

struct Args {
    op: String,
    names: Vec<String>,
    repo: PathBuf,
    name: Option<String>,
    reference: Option<String>,
    depth: u32,
    min_tier: Tier,
    limit: usize,
}

fn parse(argv: &[&str]) -> Result<Args, String> {
    let mut it = argv.iter();
    let op = it.next().ok_or(USAGE)?.to_string();
    let mut a = Args {
        op,
        names: Vec::new(),
        repo: PathBuf::from("."),
        name: None,
        reference: None,
        depth: 1,
        min_tier: Tier::Candidate,
        limit: 50,
    };
    while let Some(x) = it.next() {
        let mut v = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or_else(|| format!("`{x}` needs a value"))
        };
        match *x {
            "--repo" => a.repo = PathBuf::from(v()?),
            "--name" => a.name = Some(v()?),
            "--ref" => a.reference = Some(v()?),
            "--depth" => a.depth = v()?.parse().map_err(|_| "--depth needs a number")?,
            "--limit" => a.limit = v()?.parse().map_err(|_| "--limit needs a number")?,
            "--min-tier" => {
                let t = v()?;
                a.min_tier = Tier::parse(&t).ok_or(format!("unknown tier `{t}`"))?;
            }
            s if s.starts_with("--") => return Err(format!("unknown option `{s}`\n{USAGE}")),
            s => a.names.push(s.to_string()),
        }
    }
    Ok(a)
}

fn table(a: &Args) -> Result<(LinkTable, String), String> {
    let name = match &a.name {
        Some(n) => n.clone(),
        None => std::fs::canonicalize(&a.repo)
            .map(|p| format!("local:{}", p.display()))
            .map_err(|e| format!("{}: {e}", a.repo.display()))?,
    };
    let idx = open()?;
    let refs: Vec<String> = match &a.reference {
        Some(r) => vec![r.clone()],
        None => vec![overlay_ref("default"), "HEAD".into()],
    };
    for r in &refs {
        if let Some(state) = idx.catalog.resolve(&name, r).map_err(|e| e.to_string())?
            && let Some(g) = idx
                .catalog
                .generation(&state.generation)
                .map_err(|e| e.to_string())?
        {
            return match graph::load(&idx.store, &g).map_err(|e| e.to_string())? {
                Some(t) => Ok((t, format!("{} ({r})", g.id))),
                None => Err(format!(
                    "generation {} has no graph; run `cerag index` again",
                    g.id
                )),
            };
        }
    }
    Err(format!("nothing indexed for {name}; run `cerag index` first"))
}

fn at(t: &LinkTable, n: u32) -> String {
    format!("{}:{}", t.node_path(n), t.nodes.line[n as usize])
}

fn resolve_names(t: &LinkTable, name: &str) -> Vec<u32> {
    if let Some(n) = t.find(name) {
        return vec![n];
    }
    t.find_name(name)
}

/// `cerag graph ...`
pub fn graph(argv: &[&str]) -> ExitCode {
    let a = match parse(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("cerag: {e}");
            return ExitCode::from(2);
        }
    };
    let (t, which) = match table(&a) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    let lim = Limits {
        depth: a.depth,
        nodes: a.limit,
        min_tier: a.min_tier,
        ..Limits::default()
    };
    println!("graph of {which} · {}", t.extractor);
    match a.op.as_str() {
        "stats" => {
            let s = t.stats;
            println!(
                "files {} · symbols {} · edges {} (resolved {}, candidate {}) · import cycles {}",
                s.files, s.symbols, s.edges, s.resolved_edges, s.candidate_edges, s.import_cycles
            );
            println!(
                "references {}: resolved {}, candidate sets {}, locals {}, external {}, unresolved {}",
                s.refs, s.refs_resolved, s.refs_candidate, s.refs_local, s.refs_external, s.refs_unresolved
            );
        }
        "unresolved" => {
            for u in t.unresolved.iter().take(a.limit) {
                let q = if u.qualifier.is_empty() {
                    String::new()
                } else {
                    format!("{}.", u.qualifier)
                };
                println!(
                    "{}:{}  {q}{}  ({})",
                    t.files[u.file as usize], u.line, u.name, u.reason
                );
            }
        }
        "cycles" => {
            for c in &t.cycles {
                let paths: Vec<&str> = c.iter().map(|&n| t.node_path(n)).collect();
                println!("{}", paths.join(" -> "));
            }
        }
        op => {
            let Some(first) = a.names.first() else {
                eprintln!("cerag: {USAGE}");
                return ExitCode::from(2);
            };
            let starts = resolve_names(&t, first);
            if starts.is_empty() {
                return fail(format!("no symbol named `{first}`"));
            }
            if starts.len() > 1 && op != "show" {
                println!("`{first}` names {} symbols; using all of them:", starts.len());
            }
            if op == "path" {
                let Some(second) = a.names.get(1) else {
                    eprintln!("cerag: {USAGE}");
                    return ExitCode::from(2);
                };
                let ends = resolve_names(&t, second);
                let Some((&s, &e)) = starts.first().zip(ends.first()) else {
                    return fail(format!("no symbol named `{second}`"));
                };
                match traverse::shortest_path(
                    &t,
                    s,
                    e,
                    Limits {
                        depth: a.depth.max(6),
                        ..lim
                    },
                ) {
                    (Some(p), _) => {
                        for id in p {
                            let e = t.edge(id);
                            println!(
                                "{} -[{} {}]-> {}  ({}:{})",
                                t.nodes.qualified[e.src as usize],
                                e.kind.name(),
                                e.tier.name(),
                                t.nodes.qualified[e.dst as usize],
                                t.files[e.file as usize],
                                e.line
                            );
                        }
                    }
                    (None, trunc) => println!(
                        "no path{}",
                        trunc.map(|r| format!(" (stopped: {r})")).unwrap_or_default()
                    ),
                }
                return ExitCode::SUCCESS;
            }
            for &n in starts.iter().take(10) {
                println!(
                    "▸ {} {}  {}",
                    t.nodes.qualified[n as usize],
                    at(&t, n),
                    t.nodes.key[n as usize]
                );
                let tr = match op {
                    "show" => {
                        let nb = traverse::neighbourhood(&t, n);
                        println!("    out {:?}", nb.out);
                        println!("    in  {:?}", nb.inc);
                        continue;
                    }
                    "refs" => traverse::reverse_references(&t, n, lim),
                    "callers" => traverse::callers(&t, n, lim),
                    "callees" => traverse::callees(&t, n, lim),
                    "supers" => traverse::hierarchy(&t, n, true, lim),
                    "subs" => traverse::hierarchy(&t, n, false, lim),
                    _ => {
                        eprintln!("cerag: unknown operation `{op}`\n{USAGE}");
                        return ExitCode::from(2);
                    }
                };
                for r in &tr.reached {
                    let e = t.edge(r.via);
                    println!(
                        "    {}{} [{} {}]  {}:{}",
                        "  ".repeat(r.depth.saturating_sub(1) as usize),
                        t.nodes.qualified[r.node as usize],
                        e.kind.name(),
                        r.tier.name(),
                        t.files[e.file as usize],
                        e.line
                    );
                }
                if let Some(why) = tr.truncated {
                    println!("    … truncated ({why}); raise --depth or --limit");
                }
            }
        }
    }
    ExitCode::SUCCESS
}
