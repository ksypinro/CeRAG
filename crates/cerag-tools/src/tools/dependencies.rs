//! `dependencies`: project, package and file dependencies (TOOL-020, GRA-070; BP-15, BP-17).
//!
//! - **A project** (its name, or `.` and other project roots): the projects and packages it depends
//!   on, from its manifests and lockfiles, with requirement, resolved version, scope, licence, registry,
//!   integrity hash and the declaring manifest line; `transitive` adds the lockfile's indirect
//!   packages. `in`: the projects that depend on it.
//! - **A package name** with `in`: the projects that declare it, and the versions they resolve.
//! - **A file or directory**: imports between files from the graph; modules outside the repository
//!   from imports that resolved to nothing in it, each matched to the declared dependency it comes from
//!   where the name allows.

use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ToolError};
use crate::schema::{boolean, common, enumeration, integer, object, string};
use crate::text::visible;
use cerag_link::EdgeKind;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "target",
            string("Project name or root, package name, file or directory; empty: whole repository."),
        ),
        (
            "direction",
            enumeration(
                "out: what it imports; in: what imports it.",
                &["out", "in"],
                "out",
            ),
        ),
        (
            "transitive",
            boolean("Follow imports beyond the first step (depth 5), or add lockfile transitive packages."),
        ),
        (
            "external",
            boolean("Include packages and modules outside the repository (default true)."),
        ),
        ("limit", integer("Dependencies.", 1, 200, 50)),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "dependencies",
        title: "Inspect dependencies",
        description: "Lists what a project, directory or file depends on, or what depends on it: projects and packages with versions, licences and the declaring manifest line from manifests and lockfiles, or imports between files. Use it to see what code relies on or which projects use a package; graph follows symbol-level calls. Example: {\"target\": \"services/billing\", \"direction\": \"out\"}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    direction: Option<String>,
    #[serde(default)]
    transitive: bool,
    #[serde(default)]
    external: Option<bool>,
    #[serde(default = "fifty")]
    limit: usize,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn fifty() -> usize {
    50
}

struct Dep {
    target: String,
    kind: &'static str,
    imports: u32,
    depth: u32,
    via: BTreeSet<String>,
    package: Option<String>,
    cite: (String, u32),
    version: Option<String>,
    licence: Option<String>,
    manifest: Option<String>,
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let out_dir = match a.direction.as_deref().unwrap_or("out") {
        "out" => true,
        "in" => false,
        other => {
            return Err(ToolError::param(
                "direction",
                format!("unknown direction `{}`", visible(other)),
                &["out", "in"],
            ));
        }
    };
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let t = match super::graph_common::table(&r.view) {
        Ok(t) => t,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let target = a
        .target
        .as_deref()
        .unwrap_or("")
        .trim()
        .trim_matches('/')
        .to_string();
    // A project, or a package name asked about inward: manifest dependencies (BP-17).
    let pg = &t.projects;
    // A path that exists and is not a project root keeps the file view, even when a project has that
    // name.
    let is_path = t
        .files
        .iter()
        .any(|f| *f == target || f.starts_with(&format!("{target}/")));
    let as_project = if target.is_empty() {
        Vec::new()
    } else {
        pg.find(&target)
            .into_iter()
            .filter(|&p| !is_path || pg.projects[p as usize].root == target || target == ".")
            .collect()
    };
    let as_package = !target.is_empty()
        && as_project.is_empty()
        && !out_dir
        && pg.dependencies.iter().any(|d| d.name == target)
        && !is_path;
    if !as_project.is_empty() || as_package {
        return project_mode(engine, ctx, raw, &a, r, &t, &as_project, &target, out_dir);
    }
    let inside = |p: &str| target.is_empty() || p == target || p.starts_with(&format!("{target}/"));
    let start: BTreeSet<u32> = (0..t.files.len() as u32)
        .filter(|&f| inside(&t.files[f as usize]))
        .collect();
    if start.is_empty() {
        return Err(ToolError::param(
            "target",
            format!(
                "`{}` is not a file or directory in the graph; check it with `tree`",
                visible(&target)
            ),
            &[],
        )
        .with_scope(r.scope));
    }
    // The file a node belongs to (imports may point at a symbol), and each file's symbol nodes, which
    // are stored contiguously per file.
    let file_of = |n: u32| t.nodes.file[n as usize];
    let mut ranges = vec![(0u32, 0u32); t.files.len()];
    for n in t.files.len() as u32..t.len() as u32 {
        let f = file_of(n) as usize;
        if ranges[f] == (0, 0) {
            ranges[f] = (n, n);
        }
        ranges[f].1 = n + 1;
    }
    let mut deps: BTreeMap<String, Dep> = BTreeMap::new();
    let max_depth = if a.transitive { 5 } else { 1 };
    // Files reached, with their depth from the target (0 for the target's own files).
    let mut seen: BTreeMap<u32, u32> = start.iter().map(|&f| (f, 0)).collect();
    let mut frontier: VecDeque<(u32, u32)> = start.iter().map(|&f| (f, 0)).collect();
    while let Some((f, d)) = frontier.pop_front() {
        if d >= max_depth {
            continue;
        }
        let edges: Vec<_> = if out_dir {
            t.out_edges(f).filter(|e| e.kind == EdgeKind::Imports).collect()
        } else {
            // Imports of this file, and of anything it defines.
            let mut v: Vec<_> = t.in_edges(f).filter(|e| e.kind == EdgeKind::Imports).collect();
            let (lo, hi) = ranges[f as usize];
            for n in lo..hi {
                v.extend(t.in_edges(n).filter(|e| e.kind == EdgeKind::Imports));
            }
            v
        };
        for e in edges {
            let other = if out_dir { file_of(e.dst) } else { file_of(e.src) };
            if inside(&t.files[other as usize]) {
                continue;
            }
            let p = t.files[other as usize].clone();
            let here = t.files[f as usize].clone();
            let dep = deps.entry(p.clone()).or_insert_with(|| Dep {
                target: p.clone(),
                kind: "file",
                imports: 0,
                depth: d + 1,
                via: BTreeSet::new(),
                package: Some(t.file_project(other).to_string()).filter(|s| !s.is_empty()),
                cite: (p.clone(), 1),
                version: None,
                licence: None,
                manifest: None,
            });
            dep.imports += 1;
            dep.depth = dep.depth.min(d + 1);
            dep.via.insert(here);
            if let std::collections::btree_map::Entry::Vacant(v) = seen.entry(other) {
                v.insert(d + 1);
                frontier.push_back((other, d + 1));
            }
        }
    }
    let external = a.external.unwrap_or(true);
    if out_dir && external {
        for x in &t.externals {
            let Some(&d) = seen.get(&x.file) else {
                continue;
            };
            if d >= max_depth {
                continue;
            }
            let from = t.files[x.file as usize].clone();
            let declared = declared_for(&t.projects, &from, &x.specifier);
            let dep = deps
                .entry(format!("external {}", x.specifier))
                .or_insert_with(|| Dep {
                    target: x.specifier.clone(),
                    kind: "external",
                    imports: 0,
                    depth: d + 1,
                    via: BTreeSet::new(),
                    package: declared.map(|d| d.name.clone()),
                    cite: (from.clone(), x.line),
                    version: declared.and_then(|d| d.version.clone()),
                    licence: declared
                        .and_then(|d| d.package)
                        .and_then(|p| t.projects.packages[p as usize].licence.clone()),
                    manifest: declared.map(|d| format!("{}:{}", d.manifest, d.line)),
                });
            dep.imports += 1;
            dep.depth = dep.depth.min(d + 1);
            dep.via.insert(from);
        }
    }
    let mut list: Vec<Dep> = deps.into_values().collect();
    // Files first, then external modules; nearer first; most imported first.
    list.sort_by(|a, b| {
        (a.kind == "external")
            .cmp(&(b.kind == "external"))
            .then(a.depth.cmp(&b.depth))
            .then(b.imports.cmp(&a.imports))
            .then(a.target.cmp(&b.target))
    });
    let offset = resume(
        engine,
        "dependencies",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let total = list.len() as u64;
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if out_dir && external {
        let unmatched = list
            .iter()
            .filter(|d| d.kind == "external" && d.package.is_none())
            .count();
        if unmatched > 0 {
            notes.push(format!(
                "{unmatched} external modules match no declared dependency (standard library, or a package whose import name differs); for a project's packages and versions pass the project as `target`"
            ));
        }
    }
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for d in list.into_iter().skip(offset as usize) {
        let classes = r
            .view
            .file(&d.cite.0)
            .ok()
            .flatten()
            .map(|f| f.classes)
            .unwrap_or(0);
        let it = crate::common::item(
            &r.view,
            &d.cite.0,
            classes,
            Data::Dependency {
                target: visible(&d.target),
                dependency_kind: d.kind.into(),
                direction: if out_dir { "out".into() } else { "in".into() },
                imports: d.imports,
                depth: d.depth,
                via: d.via.iter().take(5).map(|v| visible(v)).collect(),
                package: d.package.as_deref().map(visible),
                version: d.version.as_deref().map(visible),
                licence: d.licence.as_deref().map(visible),
                manifest: d.manifest.as_deref().map(visible),
            },
            d.cite.1,
            d.cite.1,
            None,
            None,
        );
        if !page.push(it) {
            break;
        }
    }
    if total == 0 {
        notes.push(if out_dir {
            "no imports leave this target".into()
        } else {
            "nothing outside this target imports it".into()
        });
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("dependencies", raw, offset, total).notes(notes),
    ))
}

/// Import names that differ from their Python distribution names.
const PY_ALIASES: [(&str, &str); 12] = [
    ("yaml", "pyyaml"),
    ("cv2", "opencv-python"),
    ("PIL", "pillow"),
    ("sklearn", "scikit-learn"),
    ("bs4", "beautifulsoup4"),
    ("dateutil", "python-dateutil"),
    ("jwt", "pyjwt"),
    ("dotenv", "python-dotenv"),
    ("google.protobuf", "protobuf"),
    ("attr", "attrs"),
    ("magic", "python-magic"),
    ("serial", "pyserial"),
];

/// The declared dependency an external import comes from, by the importing file's project (and the
/// workspace above it): npm package names, Python top-level modules, Go module paths, Rust crate
/// names, .NET package prefixes, C and C++ include directories.
fn declared_for<'g>(
    pg: &'g cerag_projects::ProjectGraph,
    file: &str,
    spec: &str,
) -> Option<&'g cerag_projects::Dependency> {
    use cerag_projects::Family;
    let p = pg.project_of(file)?;
    let mut projects = vec![p];
    if let Some(w) = pg.projects[p as usize].workspace {
        projects.push(w);
    }
    let fam = pg.projects[p as usize].family;
    let deps = || {
        pg.dependencies
            .iter()
            .filter(|d| projects.contains(&d.project) && d.direct && d.internal.is_none())
    };
    let norm = |s: &str| cerag_projects::util::norm_name(fam, s);
    match fam {
        Family::Js => {
            let s = spec.trim_start_matches("node:");
            let parts: Vec<&str> = s.split('/').collect();
            let name = if s.starts_with('@') && parts.len() > 1 {
                format!("{}/{}", parts[0], parts[1])
            } else {
                parts[0].to_string()
            };
            deps().find(|d| d.name == name)
        }
        Family::Python => {
            let top = spec.split('.').next().unwrap_or(spec);
            let alias = PY_ALIASES
                .iter()
                .find(|(m, _)| *m == top || spec.starts_with(&format!("{m}.")))
                .map(|(_, d)| *d);
            deps().find(|d| norm(&d.name) == norm(top) || alias.is_some_and(|a| norm(&d.name) == a))
        }
        Family::Go => deps()
            .filter(|d| spec == d.name || spec.starts_with(&format!("{}/", d.name)))
            .max_by_key(|d| d.name.len()),
        Family::Rust => {
            let c = spec.split("::").next().unwrap_or(spec);
            deps().find(|d| norm(&d.name) == norm(c))
        }
        Family::Dotnet => deps()
            .filter(|d| {
                spec.eq_ignore_ascii_case(&d.name)
                    || spec
                        .to_ascii_lowercase()
                        .starts_with(&format!("{}.", d.name.to_ascii_lowercase()))
            })
            .max_by_key(|d| d.name.len()),
        Family::Native => {
            let first = spec
                .trim_matches(['<', '>', '"'])
                .split('/')
                .next()
                .unwrap_or(spec);
            let first = first.split('.').next().unwrap_or(first);
            deps().find(|d| norm(&d.name) == norm(first))
        }
        Family::Jvm => deps()
            .filter(|d| {
                d.name
                    .split(':')
                    .next()
                    .is_some_and(|g| spec.starts_with(&format!("{g}.")))
            })
            .max_by_key(|d| d.name.len()),
        _ => None,
    }
}

/// Dependencies of projects, or the projects that use a package (BP-17).
#[allow(clippy::too_many_arguments)]
fn project_mode(
    engine: &Engine,
    ctx: &CallContext,
    raw: &Value,
    a: &Args,
    r: crate::engine::Resolved<'_>,
    t: &cerag_link::LinkTable,
    projects: &[u32],
    target: &str,
    out_dir: bool,
) -> Result<Envelope, ToolError> {
    let pg = &t.projects;
    let external = a.external.unwrap_or(true);
    let mut rows: Vec<&cerag_projects::Dependency> = if projects.is_empty() {
        pg.dependencies.iter().filter(|d| d.name == target).collect()
    } else if out_dir {
        pg.dependencies
            .iter()
            .filter(|d| projects.contains(&d.project))
            .filter(|d| d.direct || a.transitive)
            .filter(|d| external || d.internal.is_some())
            .collect()
    } else {
        pg.dependencies
            .iter()
            .filter(|d| d.internal.is_some_and(|q| projects.contains(&q)))
            .collect()
    };
    // Projects first, then direct packages by scope, then transitive ones.
    rows.sort_by(|x, y| {
        (x.internal.is_none(), !x.direct, x.scope, x.name.as_str()).cmp(&(
            y.internal.is_none(),
            !y.direct,
            y.scope,
            y.name.as_str(),
        ))
    });
    let mut notes: Vec<String> = Vec::new();
    if projects.len() > 1 {
        notes.push(format!(
            "`target` names {} projects (in different ecosystems); all are listed",
            projects.len()
        ));
    }
    if out_dir && !a.transitive && !projects.is_empty() {
        let n = pg
            .dependencies
            .iter()
            .filter(|d| projects.contains(&d.project) && !d.direct)
            .count();
        if n > 0 {
            notes.push(format!(
                "{n} transitive packages from the lockfile are not listed; pass transitive=true"
            ));
        }
    }
    if !projects.is_empty() && out_dir {
        let unresolved = rows
            .iter()
            .filter(|d| d.direct && d.internal.is_none() && d.version.is_none())
            .count();
        if unresolved > 0 {
            notes.push(format!("{unresolved} declared packages have no resolved version: no lockfile covers them, or it does not list them"));
        }
    }
    let offset = resume(
        engine,
        "dependencies",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let total = rows.len() as u64;
    if total == 0 {
        notes.push(if out_dir {
            "the project declares no dependencies".into()
        } else {
            "no project depends on it".into()
        });
    }
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for d in rows.into_iter().skip(offset as usize) {
        let pkg = d.package.map(|p| &pg.packages[p as usize]);
        let (name, kind, licence) = match (out_dir || projects.is_empty(), d.internal) {
            // Inward: the dependent project is the result.
            (false, _) => {
                let q = &pg.projects[d.project as usize];
                (q.name.clone(), "project", q.licence.clone())
            }
            (true, Some(q)) if !projects.is_empty() => {
                let q = &pg.projects[q as usize];
                (q.name.clone(), "project", q.licence.clone())
            }
            _ => (d.name.clone(), "package", pkg.and_then(|p| p.licence.clone())),
        };
        let side = if !out_dir && !projects.is_empty() {
            pg.projects[d.internal.unwrap_or(d.project) as usize].name.clone()
        } else {
            pg.projects[d.project as usize].name.clone()
        };
        let classes = r
            .view
            .file(&d.manifest)
            .ok()
            .flatten()
            .map(|f| f.classes)
            .unwrap_or(0);
        let it = crate::common::item(
            &r.view,
            &d.manifest,
            classes,
            Data::Package {
                name: visible(&name),
                dependency_kind: kind.into(),
                direction: if out_dir { "out".into() } else { "in".into() },
                project: visible(&side),
                requirement: visible(&d.requirement),
                version: d.version.as_deref().map(visible),
                scope: d.scope.name().into(),
                direct: d.direct,
                licence: licence.as_deref().map(visible),
                registry: pkg.and_then(|p| p.registry.as_deref()).map(visible),
                integrity: pkg.and_then(|p| p.integrity.as_deref()).map(visible),
                manifest: visible(&format!("{}:{}", d.manifest, d.line)),
            },
            d.line,
            d.line,
            None,
            None,
        );
        if !page.push(it) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("dependencies", raw, offset, total).notes(notes),
    ))
}
