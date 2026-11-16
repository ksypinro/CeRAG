//! `repo_map`: orient in an unfamiliar repository (TOOL-020, ING-051, GRA-092; BP-11, BP-18).
//!
//! Projects, languages, entry points, then the highest-ranked files with their most important symbols
//! as signatures, fitted to a token budget.
//!
//! - **Ranking with a graph** (BP-18): a file's importance (PageRank over resolved references, stored
//!   per generation), times its role (entry point ×3, readme ×2, docs ×0.5, tests ×0.3). With `focus`
//!   and the `retrieval.personalized_ranking` flag (on by default), a Personalized PageRank seeded by
//!   the focus files ranks what is related to them, inside the focus or not, with importance breaking
//!   ties; without the flag, files under the focus are boosted ×4. Each file's symbols are its most
//!   important public ones, shown in line order.
//! - **Ranking without a graph** (a live scan): public symbol counts, entry-point names, directory
//!   depth and file classes (v0).
//! - **Budget fitting**: entries are added in rank order up to the largest count that fits (a binary
//!   search over prefix sums of their costs); the next file is added with fewer symbols when that
//!   brings the map within 10% of the budget. The result never exceeds the budget.

use super::parse;
use crate::common::{Common, Finish, Page, cite, finish, overhead, trust_for};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, Item, ToolError};
use crate::schema::{common, integer, object, string};
use crate::text::visible;
use crate::view::View;
use cerag_classify::class;
use cerag_core::trust::TrustClass;
use cerag_lexical::SymbolEntry;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("focus", string("Directory or file to centre on.")),
        ("budget_tokens", integer("Map size.", 300, 8_000, 2_000)),
    ];
    props.extend(common(false).into_iter().filter(|(k, _)| *k != "max_tokens"));
    super::ToolDef {
        name: "repo_map",
        title: "Map the repository",
        description: "Summarises the repository: projects, languages, entry points and key files with signatures, fitted to a budget. Call it first in unfamiliar code; tree lists a single directory. Example: {\"focus\": \"src\"}",
        input: object(props, &[]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    focus: Option<String>,
    #[serde(default = "budget")]
    budget_tokens: u64,
    #[serde(flatten)]
    common: Common,
}

fn budget() -> u64 {
    2_000
}

const MANIFESTS: &[(&str, &str)] = &[
    ("Cargo.toml", "cargo"),
    ("package.json", "npm"),
    ("go.mod", "go"),
    ("pyproject.toml", "python"),
    ("setup.py", "python"),
    ("pom.xml", "maven"),
    ("build.gradle", "gradle"),
    ("build.gradle.kts", "gradle"),
    ("Gemfile", "ruby"),
    ("composer.json", "php"),
    ("CMakeLists.txt", "cmake"),
    ("Package.swift", "swift"),
    ("mix.exs", "elixir"),
    ("pubspec.yaml", "dart"),
];

const ENTRY_POINTS: &[&str] = &[
    "main.rs",
    "lib.rs",
    "main.go",
    "main.py",
    "__main__.py",
    "app.py",
    "manage.py",
    "main.ts",
    "index.ts",
    "index.js",
    "main.js",
    "server.ts",
    "server.js",
    "app.ts",
    "app.js",
    "Main.java",
    "Program.cs",
    "main.c",
    "main.cpp",
    "main.swift",
    "main.kt",
];

const SKIP: u32 = class::IGNORED
    | class::GENERATED
    | class::MINIFIED
    | class::VENDORED
    | class::LOCKFILE
    | class::BINARY
    | class::SENSITIVE;

/// Symbols per file in the map.
const SYMBOLS_PER_FILE: usize = 6;

/// Most file entries considered for one map (8,000 tokens hold about 100).
const MAX_ENTRIES: usize = 400;

struct Candidate<'a> {
    path: String,
    classes: u32,
    language: Option<String>,
    role: &'static str,
    score: f64,
    symbols: Vec<&'a SymbolEntry>,
    /// Importance (mean 1) and personalised score (0 to 1), when the graph has them.
    importance: Option<f64>,
    related: Option<f64>,
}

/// How a file's role weights its rank.
fn role_weight(role: &str) -> f64 {
    match role {
        "entry point" => 3.0,
        "readme" => 2.0,
        "tests" => 0.3,
        _ => 1.0,
    }
}

fn public(s: &SymbolEntry) -> bool {
    !matches!(
        s.visibility,
        Some(cerag_facts::Visibility::Private) | Some(cerag_facts::Visibility::Protected)
    )
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let focus = a
        .focus
        .as_deref()
        .map(|f| f.trim().trim_matches('/').trim_start_matches("./").to_string())
        .filter(|f| !f.is_empty());
    let files = r.view.files().map_err(ToolError::internal)?;
    let label = r.view.cite_label();
    let mut notes = Vec::new();
    if let Some(f) = &focus
        && !files
            .iter()
            .any(|x| x.path == *f || x.path.starts_with(&format!("{f}/")))
    {
        notes.push("nothing in this scope is under `focus`; the map covers the whole repository".into());
    }

    // Symbols per path from the lexical shards, skipping documents an overlay hides.
    let view = r.view.shards().map_err(ToolError::internal)?;
    let (shards, hidden) = (&view.0, &view.1);
    let mut symbols: BTreeMap<&str, Vec<&SymbolEntry>> = BTreeMap::new();
    for sh in shards {
        for (doc, s) in &sh.symbols {
            let Some(d) = sh.docs.get(*doc as usize) else {
                continue;
            };
            if hidden.contains(&format!("{}\0{}", d.path, d.blob)) {
                continue;
            }
            symbols.entry(d.path.as_str()).or_default().push(s);
        }
    }

    let mut languages: BTreeMap<String, u64> = BTreeMap::new();
    let mut projects = Vec::new();
    let mut candidates = Vec::new();
    for f in &files {
        if f.classes & class::IGNORED != 0 {
            continue;
        }
        if let Some(l) = &f.language {
            *languages.entry(l.clone()).or_default() += 1;
        }
        let name = f.path.rsplit('/').next().unwrap_or(&f.path);
        if f.classes & (class::VENDORED | class::GENERATED | class::TEST) == 0
            && let Some((m, eco)) = MANIFESTS.iter().find(|(m, _)| *m == name)
        {
            let dir = f.path.strip_suffix(m).unwrap_or("").trim_end_matches('/');
            projects.push((dir.to_string(), f.path.clone(), *eco, f.classes));
        }
        if f.classes & SKIP != 0 {
            continue;
        }
        let syms = symbols.remove(f.path.as_str()).unwrap_or_default();
        let entry = ENTRY_POINTS.contains(&name);
        let readme = name.to_lowercase().starts_with("readme") && !f.path.contains('/');
        let n_public = syms.iter().filter(|s| public(s)).count() as f64;
        if n_public == 0.0 && !entry && !readme {
            continue;
        }
        let depth = f.path.matches('/').count() as f64;
        let mut score = (1.0 + (1.0 + n_public).ln()) / (1.0 + 0.25 * depth);
        let role = if entry {
            score *= 3.0;
            "entry point"
        } else if readme {
            score *= 2.0;
            "readme"
        } else if f.classes & class::TEST != 0 {
            score *= 0.3;
            "tests"
        } else {
            "definitions"
        };
        if f.classes & class::DOCS != 0 && !readme {
            score *= 0.5;
        }
        if let Some(fc) = &focus {
            score *= if f.path == *fc || f.path.starts_with(&format!("{fc}/")) {
                4.0
            } else {
                0.5
            };
        }
        candidates.push(Candidate {
            path: f.path.clone(),
            classes: f.classes,
            language: f.language.clone(),
            role,
            score,
            symbols: syms,
            importance: None,
            related: None,
        });
    }
    // Graph ranking (BP-18): importance, and Personalized PageRank from the focus.
    let graph = r.view.graph().ok().flatten();
    let mut ranking =
        "v0 ranking: public symbols, entry points, depth and file classes (no graph: run `cerag index`)";
    let mut node_rank: std::collections::HashMap<(&str, &str, u32), f32> = std::collections::HashMap::new();
    let mut ranked_table = None;
    if let Some(t) = graph
        .as_ref()
        .filter(|t| t.importance.file.len() == t.files.len() && !t.files.is_empty())
    {
        let fidx: std::collections::HashMap<&str, u32> = t
            .files
            .iter()
            .enumerate()
            .map(|(i, p)| (p.as_str(), i as u32))
            .collect();
        let personalised = focus.is_some() && t.flag("retrieval.personalized_ranking");
        let mut related: std::collections::HashMap<u32, f64> = std::collections::HashMap::new();
        if personalised && let Some(fc) = &focus {
            let seeds: Vec<(u32, f64)> = t
                .files
                .iter()
                .enumerate()
                .filter(|(_, p)| *p == fc || p.starts_with(&format!("{fc}/")))
                .map(|(i, _)| (i as u32, 1.0))
                .take(2_000)
                .collect();
            let (ppr, cut) = cerag_link::rank::personalized_files(
                &t.importance,
                t.files.len(),
                &seeds,
                cerag_link::rank::PprLimits::default(),
            );
            let max = ppr.first().map(|x| x.1).unwrap_or(0.0);
            if max > 0.0 {
                related = ppr.into_iter().map(|(f, s)| (f, s / max)).collect();
            }
            if cut {
                notes.push(
                    "the focus's neighbourhood was cut at 20,000 files; the map ranks within it".into(),
                );
            }
        }
        for c in candidates.iter_mut() {
            let Some(&fi) = fidx.get(c.path.as_str()) else {
                continue;
            };
            let imp = t.importance.file[fi as usize] as f64;
            let mut score = (1.0 + (1.0 + imp).ln()) * role_weight(c.role);
            if c.classes & class::DOCS != 0 && c.role != "readme" {
                score *= 0.5;
            }
            if let Some(fc) = &focus {
                let inside = c.path == *fc || c.path.starts_with(&format!("{fc}/"));
                if personalised {
                    // The personalised score ranks; importance only breaks ties (files the walk
                    // does not reach come last).
                    let rel = related.get(&fi).copied().unwrap_or(0.0);
                    score = role_weight(c.role) * (rel + 1e-3 * (1.0 + (1.0 + imp).ln()));
                    if c.classes & class::DOCS != 0 && c.role != "readme" {
                        score *= 0.5;
                    }
                    c.related = Some(rel);
                } else {
                    score *= if inside { 4.0 } else { 0.5 };
                }
            }
            c.importance = Some(imp);
            c.score = score;
        }
        ranked_table = Some(t);
        ranking = if personalised {
            "ranking: importance (PageRank over resolved references) personalised from the focus (Personalized PageRank)"
        } else if focus.is_some() {
            "ranking: importance (PageRank over resolved references), with files under the focus boosted"
        } else {
            "ranking: importance (PageRank over resolved references), entry points, readmes and file classes"
        };
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    // Symbol importance, for the files that can be shown only.
    if let Some(t) = ranked_table {
        let shown: std::collections::HashSet<&str> = candidates
            .iter()
            .take(MAX_ENTRIES)
            .map(|c| c.path.as_str())
            .collect();
        for n in t.files.len() as u32..t.len() as u32 {
            let file = t.files[t.nodes.file[n as usize] as usize].as_str();
            if shown.contains(file) {
                node_rank.insert(
                    (
                        file,
                        t.nodes.qualified[n as usize].as_str(),
                        t.nodes.line[n as usize],
                    ),
                    t.importance.node.get(n as usize).copied().unwrap_or(0.0),
                );
            }
        }
    }
    cerag_telemetry::recorder::decide("repo_map.rank", || {
        let top: Vec<Value> = candidates
            .iter()
            .take(50)
            .map(|c| json!({"path": c.path, "score": c.score, "role": c.role, "importance": c.importance, "related": c.related}))
            .collect();
        json!({"focus": focus, "ranking": ranking, "candidates": candidates.len(), "top": top})
    });

    // The project graph (BP-17) when the index has one; otherwise manifests found by name.
    let graph = r.view.graph().ok().flatten();
    let pg = graph
        .as_ref()
        .map(|g| &g.projects)
        .filter(|pg| !pg.projects.is_empty());
    let n_projects = pg.map(|pg| pg.projects.len()).unwrap_or(projects.len());
    let cap = a.budget_tokens.clamp(300, 8_000);
    let mut page = Page::new(cap, 400, overhead(&r.scope, &r.notes, ctx), ctx.family);
    page.push(Item {
        citation: format!("repository@{label}"),
        id: None,
        trust: TrustClass::System,
        class: Vec::new(),
        data: Data::Status {
            status: json!({
                "files": files.iter().filter(|f| f.classes & class::IGNORED == 0).count(),
                "languages": languages,
                "projects": n_projects,
            }),
        },
        score: None,
        reason: None,
        project: None,
        licence: None,
    });
    if let Some(pg) = pg {
        let mut order: Vec<usize> = (0..pg.projects.len()).collect();
        if let Some(fc) = &focus {
            // Projects at or under the focus first.
            order.sort_by_key(|&i| {
                let root = &pg.projects[i].root;
                !(root == fc || root.starts_with(&format!("{fc}/")) || fc.starts_with(&format!("{root}/")))
            });
        }
        for &i in order.iter().take(20) {
            let p = &pg.projects[i];
            let mut kinds: BTreeMap<&str, u32> = BTreeMap::new();
            for (_, t) in pg.targets_of(i as u32) {
                *kinds.entry(t.kind.name()).or_default() += 1;
            }
            let targets = (!kinds.is_empty()).then(|| {
                kinds
                    .iter()
                    .map(|(k, n)| format!("{k} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let classes = files
                .iter()
                .find(|f| f.path == p.manifest)
                .map(|f| f.classes)
                .unwrap_or(0);
            let ok = page.push(Item {
                citation: cite(&p.manifest, 0, 0, &label),
                id: None,
                trust: trust_for(classes),
                class: View::class_names(classes),
                data: Data::Project {
                    path: visible(if p.root.is_empty() { "." } else { &p.root }),
                    manifest: visible(&p.manifest),
                    ecosystem: p.ecosystems.join("+"),
                    name: Some(visible(&p.name)),
                    version: p.version.as_deref().map(visible),
                    licence: p.licence.as_deref().map(visible),
                    targets,
                    dependencies: Some(pg.deps_of(i as u32).filter(|d| d.direct).count() as u32),
                },
                score: None,
                reason: None,
                project: None,
                licence: None,
            });
            if !ok {
                break;
            }
        }
    } else {
        for (dir, manifest, eco, classes) in projects.iter().take(20) {
            let ok = page.push(Item {
                citation: cite(manifest, 0, 0, &label),
                id: None,
                trust: trust_for(*classes),
                class: View::class_names(*classes),
                data: Data::Project {
                    path: visible(if dir.is_empty() { "." } else { dir }),
                    manifest: visible(manifest),
                    ecosystem: eco.to_string(),
                    name: None,
                    version: None,
                    licence: None,
                    targets: None,
                    dependencies: None,
                },
                score: None,
                reason: None,
                project: None,
                licence: None,
            });
            if !ok {
                break;
            }
        }
    }

    let total = 1 + n_projects.min(20) as u64 + candidates.len() as u64;
    // File entries, each with its most important public symbols, shown in line order.
    let entry = |c: &Candidate, k: usize| -> Item {
        let mut syms: Vec<&SymbolEntry> = c.symbols.iter().copied().filter(|s| public(s)).collect();
        if node_rank.is_empty() {
            let top = |s: &SymbolEntry| s.qualified != s.name;
            syms.sort_by(|x, y| top(x).cmp(&top(y)).then(x.line.cmp(&y.line)));
        } else {
            let imp = |s: &SymbolEntry| {
                node_rank
                    .get(&(c.path.as_str(), s.qualified.as_str(), s.line))
                    .copied()
                    .unwrap_or(0.0)
            };
            syms.sort_by(|x, y| imp(y).total_cmp(&imp(x)).then(x.line.cmp(&y.line)));
        }
        syms.truncate(k);
        syms.sort_by_key(|s| s.line);
        let lines: Vec<String> = syms
            .iter()
            .map(|s| {
                let sig: String = s.signature.chars().take(160).collect();
                format!("{}: {}", s.line, visible(&sig))
            })
            .collect();
        Item {
            citation: cite(&c.path, 0, 0, &label),
            id: None,
            trust: trust_for(c.classes),
            class: View::class_names(c.classes),
            data: Data::MapFile {
                path: visible(&c.path),
                language: c.language.clone(),
                role: c.role.into(),
                symbols: lines,
            },
            score: Some(crate::envelope::round_score(c.score)),
            reason: None,
            project: None,
            licence: None,
        }
    };
    // Budget fitting: the largest number of entries whose costs fit, by binary search over the prefix
    // sums; then the next entry with fewer symbols if that brings the map within 10% of the budget.
    notes.push(ranking.into());
    let reserve =
        crate::tokens::estimate(&serde_json::to_string(&notes).unwrap_or_default(), ctx.family) + 40;
    let room = cap.saturating_sub(page.used() + reserve);
    let fit: Vec<Item> = if page.full {
        Vec::new()
    } else {
        let full: Vec<Item> = candidates
            .iter()
            .take(MAX_ENTRIES)
            .map(|c| entry(c, SYMBOLS_PER_FILE))
            .collect();
        let mut prefix = Vec::with_capacity(full.len() + 1);
        prefix.push(0u64);
        for it in &full {
            prefix.push(prefix.last().copied().unwrap_or(0) + page.cost(it));
        }
        let n = prefix.partition_point(|&p| p <= room).saturating_sub(1);
        let mut chosen: Vec<Item> = full.into_iter().take(n).collect();
        let used = prefix[n];
        if n < candidates.len().min(MAX_ENTRIES) && room.saturating_sub(used) * 10 > cap {
            for k in (0..SYMBOLS_PER_FILE).rev() {
                let it = entry(&candidates[n], k);
                if used + page.cost(&it) <= room {
                    chosen.push(it);
                    break;
                }
            }
        }
        chosen
    };
    let mut shown = 0usize;
    for it in fit {
        if !page.push(it) {
            break;
        }
        shown += 1;
    }
    if candidates.is_empty() {
        notes.push("no files with symbols were found; use `tree` to browse".into());
    }
    if projects.len() > 20 {
        notes.push(format!("{} projects; the map lists the first 20", projects.len()));
    }
    // The map is a single budgeted view: the omitted count says how much did not fit, with no cursor.
    let mut f = Finish::items("repo_map", raw, 0, page.items.len() as u64).notes(notes);
    f.unit = "files";
    let omitted = total.saturating_sub(page.items.len() as u64);
    let mut env = finish(engine, ctx, r, page, f);
    let more = |n: u64| format!("{n} more files did not fit; raise `budget_tokens` or set `focus`");
    if omitted > 0 {
        env.omitted = omitted;
        env.notes.push(more(omitted));
        env.tokens = crate::tokens::estimate(&serde_json::to_string(&env).unwrap_or_default(), ctx.family);
    }
    let tokens_of =
        |env: &Envelope| crate::tokens::estimate(&serde_json::to_string(env).unwrap_or_default(), ctx.family);
    // Fill: the estimate reserved room for notes; use what is left on the next entries.
    let mut next = shown;
    'fill: for _ in 0..20 {
        if next >= candidates.len() || env.tokens >= cap {
            break;
        }
        for k in (0..=SYMBOLS_PER_FILE).rev() {
            env.results.push(entry(&candidates[next], k));
            env.omitted = env.omitted.saturating_sub(1);
            let n = env.omitted;
            env.notes
                .retain(|x| !x.ends_with("raise `budget_tokens` or set `focus`"));
            if n > 0 {
                env.notes.push(more(n));
            }
            env.tokens = tokens_of(&env);
            if env.tokens <= cap {
                next += 1;
                continue 'fill;
            }
            env.results.pop();
            env.omitted += 1;
            env.notes
                .retain(|x| !x.ends_with("raise `budget_tokens` or set `focus`"));
            env.notes.push(more(env.omitted));
            env.tokens = tokens_of(&env);
        }
        break;
    }
    // Never over the budget: drop the last entries if the estimate was short.
    while env.tokens > cap && env.results.len() > 1 {
        env.results.pop();
        env.omitted += 1;
        if let Some(n) = env
            .notes
            .iter_mut()
            .find(|n| n.ends_with("raise `budget_tokens` or set `focus`"))
        {
            *n = more(env.omitted);
        } else {
            env.notes.push(more(env.omitted));
        }
        env.tokens = crate::tokens::estimate(&serde_json::to_string(&env).unwrap_or_default(), ctx.family);
    }
    Ok(env)
}
