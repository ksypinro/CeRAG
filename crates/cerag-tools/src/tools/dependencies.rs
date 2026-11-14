//! `dependencies`: what a file or directory imports, or what imports it (TOOL-020, BP-15).
//!
//! Dependencies between files come from the graph's import edges; modules outside the repository come
//! from imports that resolved to nothing in it. Versions, licences and declaring manifests need the
//! manifest and lockfile parsers of BP-17.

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
            string("File or directory; empty for the whole repository."),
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
            boolean("Follow imports beyond the first step (depth 5)."),
        ),
        (
            "external",
            boolean("Include modules outside the repository (default true)."),
        ),
        ("limit", integer("Dependencies.", 1, 200, 50)),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "dependencies",
        title: "Inspect dependencies",
        description: "Lists the files and external modules a file or directory imports, or the files that import it, with counts, from the code graph. Use it to see what code relies on; graph follows symbol-level calls. Example: {\"target\": \"src/web\", \"direction\": \"out\"}",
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
            let dep = deps
                .entry(format!("external {}", x.specifier))
                .or_insert_with(|| Dep {
                    target: x.specifier.clone(),
                    kind: "external",
                    imports: 0,
                    depth: d + 1,
                    via: BTreeSet::new(),
                    package: None,
                    cite: (from.clone(), x.line),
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
        notes.push(
            "external modules are listed as imported; their versions and licences need manifest parsing (BP-17)"
                .into(),
        );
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
