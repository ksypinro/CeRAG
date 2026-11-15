//! `repo_map` v0: orient in an unfamiliar repository (TOOL-020).
//!
//! Projects found by their manifests, languages, entry points, and the highest-ranked files with their
//! top symbols as signatures, fitted to a token budget. Ranking v0 uses what the lexical index already
//! holds: public symbol counts, entry-point names, directory depth and file classes. Graph ranking
//! (PageRank over references) replaces it in BP-18.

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

struct Candidate {
    path: String,
    classes: u32,
    language: Option<String>,
    role: &'static str,
    score: f64,
    symbols: Vec<SymbolEntry>,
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
    let mut symbols: BTreeMap<String, Vec<SymbolEntry>> = BTreeMap::new();
    for sh in shards {
        for (doc, s) in &sh.symbols {
            let Some(d) = sh.docs.get(*doc as usize) else {
                continue;
            };
            if hidden.contains(&format!("{}\0{}", d.path, d.blob)) {
                continue;
            }
            symbols.entry(d.path.clone()).or_default().push(s.clone());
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
        let syms = symbols.remove(&f.path).unwrap_or_default();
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
        });
    }
    candidates.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));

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
    for c in &candidates {
        if page.full {
            break;
        }
        let mut syms: Vec<&SymbolEntry> = c.symbols.iter().filter(|s| public(s)).collect();
        syms.sort_by(|x, y| {
            let top = |s: &SymbolEntry| s.qualified != s.name;
            top(x).cmp(&top(y)).then(x.line.cmp(&y.line))
        });
        let lines: Vec<String> = syms
            .iter()
            .take(SYMBOLS_PER_FILE)
            .map(|s| {
                let sig: String = s.signature.chars().take(160).collect();
                format!("{}: {}", s.line, visible(&sig))
            })
            .collect();
        let it = Item {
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
        };
        if !page.push(it) {
            break;
        }
    }
    if candidates.is_empty() {
        notes.push("no files with symbols were found; use `tree` to browse".into());
    }
    if projects.len() > 20 {
        notes.push(format!("{} projects; the map lists the first 20", projects.len()));
    }
    notes.push(
        "v0 ranking: public symbols, entry points, depth and file classes; graph ranking is not built yet"
            .into(),
    );
    // The map is a single budgeted view: the omitted count says how much did not fit, with no cursor.
    let mut f = Finish::items("repo_map", raw, 0, page.items.len() as u64).notes(notes);
    f.unit = "files";
    let omitted = total.saturating_sub(page.items.len() as u64);
    let mut env = finish(engine, ctx, r, page, f);
    if omitted > 0 {
        env.omitted = omitted;
        env.notes.push(format!(
            "{omitted} more files did not fit; raise `budget_tokens` or set `focus`"
        ));
        env.tokens = crate::tokens::estimate(&serde_json::to_string(&env).unwrap_or_default(), ctx.family);
    }
    Ok(env)
}
