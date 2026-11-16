//! `outline`: the structure of a file or directory (TOOL-020).

use super::{parse, parse_kinds, target};
use crate::common::{Common, Finish, Page, cite, finish, overhead, resume, symbol_id, trust_for};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Detail, Envelope, ErrorCode, Item, ToolError};
use crate::schema::{common, detail, integer, object, string, strings};
use crate::text::{visible, visible_lines};
use crate::view::{FileInfo, View};
use cerag_facts::{FactSegment, Symbol};
use serde::Deserialize;
use serde_json::Value;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "path",
            string("File, or directory for its files' top-level symbols."),
        ),
        ("depth", integer("Nesting levels.", 1, 8, 2)),
        ("kinds", strings("Symbol kinds, e.g. class.", None)),
        ("detail", detail()),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "outline",
        title: "Outline a file or directory",
        description: "Lists the symbols of a file with signatures, line ranges and ids; for a directory, each file's top-level symbols. Use it before reading a file, then open a symbol by id. Example: {\"path\": \"src/app.py\"}",
        input: object(props, &["path"]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    path: String,
    #[serde(default = "two")]
    depth: u32,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    detail: Detail,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn two() -> u32 {
    2
}

/// Nesting depth of a symbol in its outline.
pub(super) fn depth_of(f: &FactSegment, s: &Symbol) -> u32 {
    let mut d = 0;
    let mut p = s.parent;
    while let Some(i) = p {
        d += 1;
        p = f.outline.get(i as usize).and_then(|s| s.parent);
    }
    d
}

/// The occurrence number of a symbol among symbols with the same qualified name.
pub(super) fn nth_of(f: &FactSegment, s: &Symbol) -> usize {
    f.outline
        .iter()
        .filter(|o| o.id <= s.id && o.qualified_name == s.qualified_name)
        .count()
}

/// A symbol as a labelled result.
pub(super) fn symbol_item(
    view: &View<'_>,
    file: &FileInfo,
    f: &FactSegment,
    s: &Symbol,
    detail: Detail,
) -> Item {
    let line = f.line_of(s.name_range.start);
    let end = f
        .line_of(s.body_range.end.saturating_sub(1).max(s.body_range.start))
        .max(line);
    let id = symbol_id(&file.path, &s.qualified_name, nth_of(f, s));
    let doc = match detail {
        Detail::Locations => None,
        Detail::Snippets => s.doc.as_ref().map(|d| {
            let first = d.split("\n\n").next().unwrap_or(d);
            visible_lines(&first.chars().take(400).collect::<String>())
        }),
        Detail::Full => s.doc.as_ref().map(|d| visible_lines(d)),
    };
    Item {
        citation: cite(&file.path, line, end, &view.cite_label()),
        id: Some(visible(&id)),
        trust: trust_for(file.classes),
        class: View::class_names(file.classes),
        data: Data::Symbol {
            id: visible(&id),
            name: visible(&s.name),
            qualified: visible(&s.qualified_name),
            symbol_kind: s.kind.name().to_string(),
            signature: if detail == Detail::Locations {
                String::new()
            } else {
                visible(&s.signature)
            },
            visibility: s.visibility.map(|v| format!("{v:?}").to_lowercase()),
            doc,
            path: visible(&file.path),
            line,
            end_line: end,
            depth: depth_of(f, s),
            language: Some(f.language.clone()),
            tier: f.tier,
            uses: None,
        },
        score: None,
        reason: None,
        project: None,
        licence: None,
    }
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let kinds = parse_kinds(&a.kinds)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let prefix = a
        .path
        .trim()
        .trim_matches('/')
        .trim_start_matches("./")
        .to_string();
    let files = r.view.files().map_err(ToolError::internal)?;
    let dir: Vec<&FileInfo> = files
        .iter()
        .filter(|f| prefix.is_empty() || f.path.starts_with(&format!("{prefix}/")))
        .filter(|f| f.classes & cerag_classify::class::IGNORED == 0)
        .collect();
    let single = if prefix.is_empty() || !dir.is_empty() {
        None
    } else {
        match target::resolve(&r.view, "path", &prefix) {
            Ok(t) => Some(t.file),
            Err(e) => return Err(e.with_scope(r.scope)),
        }
    };
    let keep = |s: &Symbol| kinds.is_empty() || kinds.contains(&s.kind);
    let mut notes = Vec::new();
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let offset = resume(
        engine,
        "outline",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let mut page = Page::new(cap, 500, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let Some(file) = single else {
        // A directory: top-level symbols of each file, paged by file so facts are read only for the
        // files shown.
        if dir.is_empty() {
            return Err(
                ToolError::new(ErrorCode::NotFound, "no files under that directory in this scope")
                    .with_scope(r.scope),
            );
        }
        let mut done = 0u64;
        'files: for file in dir.iter().skip(offset as usize) {
            if let Some(f) = r.view.facts(&file.path).map_err(ToolError::internal)? {
                for s in f.children(None).filter(|s| keep(s)) {
                    if !page.push(symbol_item(&r.view, file, &f, s, a.detail)) {
                        break 'files;
                    }
                }
            }
            done += 1;
        }
        if page.items.is_empty() && done as usize + offset as usize >= dir.len() {
            notes.push(
                "no symbols in these files; they may be data or documentation, use `tree` or `open`".into(),
            );
        }
        let mut f = Finish::items("outline", raw, offset, dir.len() as u64).notes(notes);
        f.advance = Some(done.max(1).min(dir.len() as u64 - offset.min(dir.len() as u64)));
        f.unit = "files";
        return Ok(finish(engine, ctx, r, page, f));
    };
    let mut entries: Vec<Item> = Vec::new();
    match r.view.facts(&file.path).map_err(ToolError::internal)? {
        Some(f) => {
            for s in &f.outline {
                if depth_of(&f, s) < a.depth && keep(s) {
                    entries.push(symbol_item(&r.view, &file, &f, s, a.detail));
                }
            }
            if f.parse_status.error_count > 0 {
                notes.push(format!(
                    "the file has {} syntax errors; the outline may be incomplete",
                    f.parse_status.error_count
                ));
            }
            if entries.is_empty() {
                notes.push(if kinds.is_empty() {
                    "the file has no symbols; use `open` to read it".into()
                } else {
                    "no symbols of those kinds; relax `kinds`".into()
                });
            }
        }
        None => notes.push(
            "symbol data is unavailable for this file (its language is lexical-only, tier 3); use `open` to read it or `search` within it"
                .into(),
        ),
    }
    let total = entries.len() as u64;
    for it in entries.into_iter().skip(offset as usize) {
        if !page.push(it) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("outline", raw, offset, total).notes(notes),
    ))
}
