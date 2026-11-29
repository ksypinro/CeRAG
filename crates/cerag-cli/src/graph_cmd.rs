//! `cerag graph stats|show|path|unresolved|cycles|projects`: inspect the graph of a generation (BP-14,
//! BP-17). `cerag graph accuracy SCIP` measures it against a compiler-grade index (BP-21).
//! `cerag graph SYMBOL --relation R` is the `graph` tool (BP-15), routed to the tool commands.

use crate::index_cmd::{fail, open};
use cerag_catalog::{graph, overlay_ref};
use cerag_link::traverse::{self, Limits};
use cerag_link::{LinkTable, Tier};
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage: cerag graph stats|show NAME|path FROM TO|unresolved|cycles|projects [PROJECT]|accuracy SCIP [--repo DIR] [--name REPO] \
[--ref REF] [--depth N] [--limit N] [--max-files N] [--sample N] [--json]; for callers, callees, hierarchy and imports use `cerag graph SYMBOL --relation R`";

struct Args {
    op: String,
    names: Vec<String>,
    repo: PathBuf,
    name: Option<String>,
    reference: Option<String>,
    depth: u32,
    min_tier: Tier,
    show_hidden: bool,
    limit: usize,
    max_files: usize,
    sample: usize,
    examples: usize,
    json: bool,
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
        show_hidden: false,
        limit: 50,
        max_files: 20,
        sample: 300,
        examples: 0,
        json: false,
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
            "--max-files" => a.max_files = v()?.parse().map_err(|_| "--max-files needs a number")?,
            "--sample" => a.sample = v()?.parse().map_err(|_| "--sample needs a number")?,
            "--json" => a.json = true,
            "--show-hidden" => a.show_hidden = true,
            "--examples" => a.examples = v()?.parse().map_err(|_| "--examples needs a number")?,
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

fn table(a: &Args) -> Result<(LinkTable, String, String), String> {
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
                Some(t) => Ok((t, format!("{} ({r})", g.id), g.commit.clone())),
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
    let (t, which, commit) = match table(&a) {
        Ok(x) => x,
        Err(e) => return fail(e),
    };
    let lim = Limits {
        depth: a.depth,
        nodes: a.limit,
        min_tier: a.min_tier,
        show_hidden: a.show_hidden,
        ..Limits::default()
    };
    // Machine-readable output stays parseable: the header goes to standard error with `--json`.
    if a.json {
        eprintln!("graph of {which} · {}", t.extractor);
    } else {
        println!("graph of {which} · {}", t.extractor);
    }
    match a.op.as_str() {
        "stats" => {
            let s = t.stats;
            println!(
                "files {} · symbols {} · edges {} (resolved {}, candidate {}) · import cycles {}",
                s.files, s.symbols, s.edges, s.resolved_edges, s.candidate_edges, s.import_cycles
            );
            let exact = t
                .edges
                .tier
                .iter()
                .filter(|&&tier| tier == Tier::Exact as u8)
                .count();
            if exact != 0 {
                println!("  {exact} exact edges");
            }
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
            let linked = t
                .importance
                .file_edges
                .iter()
                .flat_map(|e| [e.0, e.1])
                .collect::<std::collections::BTreeSet<u32>>()
                .len();
            println!(
                "importance: file graph {} edges over {linked} of {} files · PageRank rounds {} (files), {} (nodes)",
                t.importance.file_edges.len(),
                t.files.len(),
                t.importance.rounds.0,
                t.importance.rounds.1
            );
            let clustered: usize = t.similar.clusters.iter().map(Vec::len).sum();
            println!(
                "near-duplicates: {} clusters with {clustered} members, of {} fingerprinted files and definitions",
                t.similar.clusters.len(),
                t.similar.fingerprinted
            );
            // The summary stored with each generation and compared for regressions (GRA-083).
            let s = cerag_link::stats::summary(&t);
            println!(
                "edges by kind (resolved / candidate) · resolved share {:.1}% · unresolved references {:.1}%",
                s.resolved_share() * 100.0,
                s.unresolved_rate() * 100.0
            );
            for (k, (r, c)) in &s.edges {
                println!("  {k:<13} {r:>9} / {c}");
            }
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
        "accuracy" => {
            let Some(scip) = a.names.first() else {
                return fail("usage: cerag graph accuracy SCIP_FILE [--sample N] [--json]");
            };
            if let Err(e) = accuracy(&t, &a, scip, &commit) {
                return fail(e);
            }
        }
        "rank-ablation" => {
            if let Err(e) = ablation(&t, &a.repo, &commit, a.limit.max(1) * 40, a.max_files) {
                return fail(e);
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

/// `cerag graph rank-ablation`: the personalised-ranking ablation (BP-18, GRA-092) on the repository's
/// history. Each query is a commit that changed 2 to 20 indexed files and one directory among them:
/// `repo_map` is focused on that directory, and the commit's other changed files are the relevant
/// set (files that change together are related to the focus). Rankers:
/// - `importance`: global PageRank alone;
/// - `focus-boost`: what `repo_map` does with `retrieval.personalized_ranking` off;
/// - `ppr`: Personalized PageRank from the directory's files alone;
/// - `personalised`: what `repo_map` does with the flag on.
///
/// Reported: recall at 10 and 20, mean reciprocal rank, and recall at 20 of relevant files outside
/// the focus (where personalisation can help). `--limit N` reads 40·N commits; `--max-files N` sets the
/// largest commit (default 20).
fn ablation(
    t: &LinkTable,
    repo: &std::path::Path,
    commit: &str,
    max_commits: usize,
    max_files: usize,
) -> Result<(), String> {
    use cerag_link::rank::{PprLimits, personalized_files};
    use std::collections::{BTreeSet, HashMap};
    if t.importance.file.len() != t.files.len() {
        return Err("this graph has no importance scores; run `cerag index` again".into());
    }
    let r = cerag_git::Repo::open(repo).map_err(|e| e.to_string())?;
    let commits = r.changes(commit, None, max_commits).map_err(|e| e.to_string())?;
    let fidx: HashMap<&str, u32> = t
        .files
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_str(), i as u32))
        .collect();
    let imp = |f: u32| t.importance.file[f as usize] as f64;
    let dir_of = |p: &str| p.rfind('/').map(|i| p[..i].to_string()).unwrap_or_default();
    let inside = |p: &str, d: &str| d.is_empty() || p.starts_with(&format!("{d}/"));
    let names = ["importance", "focus-boost", "ppr", "personalised"];
    let mut sums = [[0f64; 4]; 4]; // per ranker: recall@10, recall@20, rr, outside recall@20
    let mut outside_queries = 0usize;
    let mut queries = 0usize;
    for c in &commits {
        if c.parents.len() > 1 {
            continue;
        }
        let changed: BTreeSet<u32> = c
            .files
            .iter()
            .filter(|f| f.status != 'D')
            .filter_map(|f| fidx.get(f.path.as_str()).copied())
            .collect();
        if !(2..=max_files).contains(&changed.len()) {
            continue;
        }
        let dirs: BTreeSet<String> = changed.iter().map(|&f| dir_of(&t.files[f as usize])).collect();
        for d in dirs.into_iter().take(3) {
            let seeds: Vec<(u32, f64)> = (0..t.files.len() as u32)
                .filter(|&f| inside(&t.files[f as usize], &d))
                .map(|f| (f, 1.0))
                .collect();
            // Relevant: changed files the focus does not already contain.
            let relevant: BTreeSet<u32> = changed
                .iter()
                .copied()
                .filter(|&f| !inside(&t.files[f as usize], &d))
                .collect();
            if relevant.is_empty() || seeds.len() > 2_000 {
                continue;
            }
            let (ppr, _) = personalized_files(&t.importance, t.files.len(), &seeds, PprLimits::default());
            let max = ppr.first().map(|x| x.1).unwrap_or(1.0).max(f64::MIN_POSITIVE);
            let rel: HashMap<u32, f64> = ppr.into_iter().map(|(f, s)| (f, s / max)).collect();
            let base = |f: u32| 1.0 + (1.0 + imp(f)).ln();
            let score = |ranker: usize, f: u32| -> f64 {
                let inn = inside(&t.files[f as usize], &d);
                let r = rel.get(&f).copied().unwrap_or(0.0);
                match ranker {
                    0 => imp(f),
                    // repo_map with the flag off: files under the focus boosted.
                    1 => base(f) * if inn { 4.0 } else { 0.5 },
                    2 => r,
                    // repo_map with the flag on: the personalised score, importance breaking ties.
                    _ => r + 1e-3 * base(f),
                }
            };
            queries += 1;
            outside_queries += 1;
            for (k, sum) in sums.iter_mut().enumerate() {
                let mut order: Vec<u32> = (0..t.files.len() as u32).collect();
                order.sort_by(|&a, &b| score(k, b).total_cmp(&score(k, a)).then(a.cmp(&b)));
                // Only files outside the focus are ranked against the relevant set.
                let order: Vec<u32> = order
                    .into_iter()
                    .filter(|&f| !inside(&t.files[f as usize], &d))
                    .collect();
                let hits = |n: usize| {
                    order.iter().take(n).filter(|f| relevant.contains(f)).count() as f64
                        / relevant.len() as f64
                };
                let rr = order
                    .iter()
                    .position(|f| relevant.contains(f))
                    .map(|p| 1.0 / (p + 1) as f64)
                    .unwrap_or(0.0);
                sum[0] += hits(10);
                sum[1] += hits(20);
                sum[2] += rr;
                sum[3] += hits(20);
            }
        }
    }
    println!(
        "rank ablation: {queries} queries from {} commits (2 to {max_files} indexed files each)",
        commits.len()
    );
    println!(
        "{:<14} {:>10} {:>10} {:>8}",
        "ranker", "recall@10", "recall@20", "MRR"
    );
    for (k, n) in names.iter().enumerate() {
        let q = queries.max(1) as f64;
        println!(
            "{n:<14} {:>10.3} {:>10.3} {:>8.3}",
            sums[k][0] / q,
            sums[k][1] / q,
            sums[k][2] / q
        );
    }
    let _ = outside_queries;
    Ok(())
}

fn pct(x: Option<f64>) -> String {
    x.map_or("-".into(), |v| format!("{:.3}", v))
}

/// `cerag graph accuracy SCIP`: the graph against a compiler-grade SCIP index of the same commit
/// (BP-21, GRA-080, EVAL-024).
fn accuracy(t: &LinkTable, a: &Args, scip: &str, commit: &str) -> Result<(), String> {
    let bytes = std::fs::read(scip).map_err(|e| format!("{scip}: {e}"))?;
    let idx = cerag_link::scip::decode(&bytes).map_err(|e| e.to_string())?;
    let repo = cerag_git::Repo::open(&a.repo).map_err(|e| e.to_string())?;
    let blobs: std::collections::HashMap<String, String> = repo
        .ls_tree(commit)
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|e| (e.path, e.oid))
        .collect();
    let opts = cerag_link::accuracy::Options {
        impact_sample: a.sample,
        corpus: None,
        examples: a.examples,
    };
    let r = cerag_link::accuracy::compare(
        t,
        &idx,
        |p| {
            let oid = blobs.get(p)?;
            repo.read_blob(oid, 16 << 20)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        },
        &opts,
    );
    if a.json {
        let v = serde_json::json!({ "report": r, "totals": r.totals() });
        println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
        return Ok(());
    }
    println!(
        "ground truth: {} · {} documents not in the graph",
        r.tool, r.documents_not_in_graph
    );
    for (lang, l) in r
        .languages
        .iter()
        .chain(std::iter::once((&"all".to_string(), &r.totals())))
    {
        println!("\n== {lang}: {} files", l.files);
        println!(
            "resolved precision {} ({} with overrides) over {} judged edges ({} correct, {} related by OVERRIDES, {} wrong target, {} external, {} local; {} unjudged)",
            pct(l.resolved.precision()),
            pct(l.resolved.precision_lenient()),
            l.resolved.judged(),
            l.resolved.correct,
            l.resolved.related,
            l.resolved.wrong_target,
            l.resolved.external,
            l.resolved.local,
            l.resolved.unjudged
        );
        if l.exact.tp + l.exact.fp > 0 {
            println!(
                "exact agreement {} · precision {} · recall {} ({} matched, {} unexpected, {} missed pairs)",
                pct(l.exact.agreement()),
                pct(l.exact.precision()),
                pct(l.exact.recall()),
                l.exact.tp,
                l.exact.fp,
                l.exact.fn_
            );
            for (kind, counts) in &l.exact_by_kind {
                println!(
                    "  {kind:<13} precision {} over {}",
                    pct(counts.precision()),
                    counts.tp + counts.fp
                );
            }
        }
        for (k, j) in &l.resolved_by_kind {
            println!("  {k:<13} precision {} over {}", pct(j.precision()), j.judged());
        }
        let cs = &l.candidate_sets;
        println!(
            "candidate sites {}: set holds the target at {} ({}), mean size {:.1}",
            cs.sites,
            cs.contains_truth,
            pct((cs.sites > 0).then(|| cs.contains_truth as f64 / cs.sites as f64)),
            if cs.sites > 0 {
                cs.targets as f64 / cs.sites as f64
            } else {
                0.0
            }
        );
        println!(
            "recall, methods and types: {} resolved, {} any tier, of {} references",
            pct(l.recall_code.recall_resolved()),
            pct(l.recall_code.recall_any()),
            l.recall_code.gold
        );
        for (k, f) in &l.recall_by_symbol {
            println!(
                "  {k:<15} {} resolved, {} any, of {}",
                pct(f.recall_resolved()),
                pct(f.recall_any()),
                f.gold
            );
        }
    }
    let i = &r.impact;
    for (k, v) in &r.examples {
        println!("\nexamples: {k}");
        for x in v {
            println!("  {x}");
        }
    }
    println!(
        "\nimpact, depth 1, {} definitions used in other files:",
        i.symbols
    );
    for (name, x) in [
        ("graph, resolved", &i.resolved),
        ("graph, with candidates", &i.with_candidates),
        ("lexical baseline", &i.lexical),
    ] {
        println!(
            "  {name:<24} precision {} recall {} F1 {}",
            pct(x.precision()),
            pct(x.recall()),
            pct(x.f1())
        );
    }
    println!(
        "  use sites {}: missed {} with resolved edges ({}), {} with any edge ({})",
        i.sites,
        i.missed_sites_resolved,
        pct((i.sites > 0).then(|| i.missed_sites_resolved as f64 / i.sites as f64)),
        i.missed_sites_any,
        pct((i.sites > 0).then(|| i.missed_sites_any as f64 / i.sites as f64))
    );
    Ok(())
}
