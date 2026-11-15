//! `cerag graph stats|show|path|unresolved|cycles|projects`: inspect the graph of a generation (BP-14,
//! BP-17).
//! `cerag graph SYMBOL --relation R` is the `graph` tool (BP-15), routed to the tool commands.

use crate::index_cmd::{fail, open};
use cerag_catalog::{graph, overlay_ref};
use cerag_link::traverse::{self, Limits};
use cerag_link::{LinkTable, Tier};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag graph stats|show NAME|path FROM TO|unresolved|cycles|projects [PROJECT] [--repo DIR] [--name REPO] \
[--ref REF] [--depth N] [--limit N]; for callers, callees, hierarchy and imports use `cerag graph SYMBOL --relation R`";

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
            println!(
                "tests: files {} · cases {} · TESTS edges {} · ownership rules {}",
                s.test_files,
                s.test_cases,
                s.tests_edges,
                t.ownership.rules.len()
            );
            let pg = &t.projects;
            println!(
                "projects {} · dependencies {} ({} direct) · packages {} · targets {} · visibility rules {} · config keys {} (used by code {}) · DOCUMENTS edges {}",
                pg.projects.len(),
                pg.dependencies.len(),
                pg.dependencies.iter().filter(|d| d.direct).count(),
                pg.packages.len(),
                pg.targets.len(),
                pg.visibility.len(),
                pg.config_keys.len(),
                s.config_uses,
                s.docs_edges
            );
            for w in pg.warnings.iter().take(10) {
                println!("warning: {w}");
            }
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
        "projects" => projects(&t, a.names.first().map(String::as_str), a.limit),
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
                if op != "show" {
                    eprintln!("cerag: unknown operation `{op}`\n{USAGE}");
                    return ExitCode::from(2);
                }
                let nb = traverse::neighbourhood(&t, n);
                println!("    out {:?}", nb.out);
                println!("    in  {:?}", nb.inc);
            }
        }
    }
    ExitCode::SUCCESS
}

/// `cerag graph projects [PROJECT]`: every project, or one project's dependencies, targets and rules.
fn projects(t: &LinkTable, which: Option<&str>, limit: usize) {
    let pg = &t.projects;
    let Some(name) = which else {
        for (i, p) in pg.projects.iter().enumerate() {
            let direct = pg.deps_of(i as u32).filter(|d| d.direct).count();
            let all = pg.deps_of(i as u32).count();
            println!(
                "{:<40} {:<24} {:<8} {} · {} targets · {direct} direct / {all} dependencies{}",
                p.name,
                if p.root.is_empty() { "." } else { &p.root },
                p.family.name(),
                p.ecosystems.join("+"),
                pg.targets_of(i as u32).count(),
                p.licence
                    .as_deref()
                    .map(|l| format!(" · {l}"))
                    .unwrap_or_default()
            );
        }
        return;
    };
    for i in pg.find(name) {
        let p = &pg.projects[i as usize];
        println!(
            "▸ {} ({}) at {} · {} · {} · manifest {}{}",
            p.name,
            p.kind,
            if p.root.is_empty() { "." } else { &p.root },
            p.family.name(),
            p.ecosystems.join("+"),
            p.manifest,
            p.version
                .as_deref()
                .map(|v| format!(" · version {v}"))
                .unwrap_or_default()
        );
        if let Some(l) = &p.licence {
            println!("  licence {l} ({})", p.licence_source.as_deref().unwrap_or(""));
        }
        for (_, tg) in pg.targets_of(i) {
            println!(
                "  target {} {} · {} ({} {})",
                tg.kind.name(),
                tg.name,
                tg.path,
                tg.source,
                tg.rule
            );
        }
        for d in pg.deps_of(i).take(limit) {
            let to = match d.internal {
                Some(q) => format!("project {}", pg.projects[q as usize].name),
                None => d.name.clone(),
            };
            println!(
                "  {} {} {to} {} {}  ({}:{})",
                if d.direct { "dep" } else { "via" },
                d.scope.name(),
                d.requirement,
                d.version.as_deref().unwrap_or("-"),
                d.manifest,
                d.line
            );
        }
        for (q, d) in pg.dependents_of(i) {
            println!(
                "  used by {} ({}:{})",
                pg.projects[q as usize].name, d.manifest, d.line
            );
        }
        for v in pg.visibility.iter().filter(|v| {
            let dir = v.source.rfind('/').map(|i| &v.source[..i]).unwrap_or("");
            pg.project_of(&format!("{dir}/x")) == Some(i) || pg.project_of(&v.source) == Some(i)
        }) {
            println!(
                "  rule {} {} -> {}  ({}:{})",
                v.kind,
                v.subject,
                v.targets.join(", "),
                v.source,
                v.line
            );
        }
    }
}
