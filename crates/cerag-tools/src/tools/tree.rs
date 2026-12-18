//! `tree`: list a directory (TOOL-020).

use super::parse;
use crate::common::{Common, Finish, Page, closest, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ErrorCode, Item, ToolError};
use crate::schema::{common, integer, object, string, strings};
use crate::text::visible;
use crate::view::View;
use cerag_classify::class;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("path", string("Directory; default: root.")),
        ("depth", integer("Levels.", 1, 6, 1)),
        (
            "include_classes",
            strings("Only these classes, e.g. source, test, docs.", None),
        ),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "tree",
        title: "List a directory",
        description: "Lists files and directories under a path with sizes, file counts, languages and classes. Use it to see a layout; use search to find code. Example: {\"path\": \"src\", \"depth\": 2}",
        input: object(props, &[]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    path: String,
    #[serde(default = "one")]
    depth: usize,
    #[serde(default)]
    include_classes: Vec<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn one() -> usize {
    1
}

#[derive(Default)]
struct Agg {
    dir: bool,
    size: u64,
    files: u64,
    classes: u32,
    language: Option<String>,
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let mut want = 0u32;
    let mut want_source = false;
    for c in &a.include_classes {
        if c == "source" {
            want_source = true;
            continue;
        }
        want |= class::bit(c).ok_or_else(|| {
            let mut names: Vec<&str> = vec!["source"];
            names.extend(class::NAMES.iter().map(|(_, n)| *n));
            ToolError::param("include_classes", format!("unknown class `{c}`"), &names)
        })?;
    }
    let filtered = want != 0 || want_source;
    let is_source = |c: u32| cerag_classify::ClassSet(c).names().first() == Some(&"source");
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let files = r.view.files().map_err(ToolError::internal)?;
    // `.`, `./src` and `src/` name the same places as ``, `src` and `src` (BP-58: agents pass `.`).
    let prefix = crate::tools::search::normalise_path_arg(&a.path);
    let visible_files: Vec<_> = files
        .iter()
        .filter(|f| f.classes & class::IGNORED == 0)
        .filter(|f| !filtered || f.classes & want != 0 || (want_source && is_source(f.classes)))
        .collect();
    let mut entries: BTreeMap<Vec<String>, Agg> = BTreeMap::new();
    let mut found = prefix.is_empty();
    for f in &visible_files {
        let rest = if prefix.is_empty() {
            f.path.as_str()
        } else if f.path == prefix {
            found = true;
            entries.insert(
                vec![f.path.clone()],
                Agg {
                    size: f.size,
                    classes: f.classes,
                    language: f.language.clone(),
                    ..Agg::default()
                },
            );
            continue;
        } else if let Some(r) = f.path.strip_prefix(&format!("{prefix}/")) {
            found = true;
            r
        } else {
            continue;
        };
        let comps: Vec<&str> = rest.split('/').collect();
        for i in 1..=a.depth.min(comps.len()) {
            let mut key: Vec<String> = if prefix.is_empty() {
                Vec::new()
            } else {
                vec![prefix.clone()]
            };
            key.extend(comps[..i].iter().map(|s| s.to_string()));
            let e = entries.entry(key).or_default();
            if i < comps.len() {
                e.dir = true;
                e.size += f.size;
                e.files += 1;
            } else {
                e.size = f.size;
                e.classes = f.classes;
                e.language = f.language.clone();
            }
        }
    }
    if !found {
        let near = closest(&prefix, files.iter().map(|f| f.path.as_str()), 3)
            .into_iter()
            .map(|p| entry_item(&r.view, p, &Agg::default(), "file"))
            .collect();
        return Err(ToolError::new(
            ErrorCode::NotFound,
            "no file or directory at `path` in this scope; see `near` for close matches, or list the root",
        )
        .with_near(near)
        .with_scope(r.scope));
    }
    let offset = resume(engine, "tree", raw, a.cursor.as_deref(), &r.view.generation_id())?;
    let (cap, cap_note) = a.common.cap();
    let mut page = Page::new(cap, 500, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let total = entries.len() as u64;
    for (key, agg) in entries.iter().skip(offset as usize) {
        let path = key.join("/");
        if !page.push(entry_item(
            &r.view,
            &path,
            agg,
            if agg.dir { "dir" } else { "file" },
        )) {
            break;
        }
    }
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if total == 0 {
        notes.push(
            "the directory has no files in this scope; relax `include_classes` or list the root".into(),
        );
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("tree", raw, offset, total).notes(notes),
    ))
}

fn entry_item(view: &View<'_>, path: &str, agg: &Agg, kind: &str) -> Item {
    let dir = kind == "dir";
    Item {
        citation: crate::common::cite(path, 0, 0, &view.cite_label()),
        id: None,
        trust: crate::common::trust_for(agg.classes),
        class: if dir {
            Vec::new()
        } else {
            View::class_names(agg.classes)
        },
        data: Data::Entry {
            path: visible(path),
            entry: kind.to_string(),
            size: agg.size,
            files: dir.then_some(agg.files),
            classes: if dir {
                Vec::new()
            } else {
                View::class_names(agg.classes)
            },
            language: agg.language.clone(),
        },
        score: None,
        reason: None,
        project: None,
        licence: None,
    }
}
