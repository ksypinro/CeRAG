//! `symbol`: inspect one symbol by id, or find symbols by name (TOOL-020).

use super::outline::symbol_item;
use super::{parse, parse_kinds, target};
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Detail, Envelope, ToolError, round_score};
use crate::schema::{common, detail, integer, object, string, strings};
use crate::text::visible;
use crate::view::FileInfo;
use serde::Deserialize;
use serde_json::Value;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        (
            "symbol",
            string("Symbol id from a result, e.g. src/a.rs#Store::new."),
        ),
        ("name", string("Name to look up when there is no id.")),
        ("kinds", strings("Symbol kinds, e.g. class.", None)),
        ("path", string("Path glob.")),
        ("limit", integer("Matches.", 1, 50, 10)),
        ("detail", detail()),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "symbol",
        title: "Inspect a symbol",
        description: "Returns a symbol's definition citation, signature, documentation, kind, visibility and \
tier, by id or by exact, prefix or fuzzy name. Use it to learn what a name is before reading it; use search \
for text that mentions a name. Example: {\"name\": \"HttpServer\"}",
        input: object(props, &[]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default = "ten")]
    limit: usize,
    #[serde(default)]
    detail: Detail,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn ten() -> usize {
    10
}

const GRAPH_NOTE: &str = "reference and caller counts need the graph layer, which is not built yet; use `search` for textual mentions";

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let kinds = parse_kinds(&a.kinds)?;
    let r = engine.resolve(
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    if let Some(id) = a.symbol.as_deref().filter(|s| !s.is_empty()) {
        let t = match target::resolve(&r.view, "symbol", id) {
            Ok(t) => t,
            Err(e) => return Err(e.with_scope(r.scope)),
        };
        let Some((_, index)) = t.symbol else {
            return Err(ToolError::param(
                "symbol",
                "that is a file location, not a symbol id; ids look like path#Name, or pass `name`",
                &[],
            )
            .with_scope(r.scope));
        };
        let f = r
            .view
            .facts(&t.file.path)
            .map_err(ToolError::internal)?
            .ok_or_else(|| ToolError::internal("facts vanished"))?;
        page.push(symbol_item(
            &r.view,
            &t.file,
            &f,
            &f.outline[index as usize],
            a.detail,
        ));
        notes.push(GRAPH_NOTE.into());
        return Ok(finish(
            engine,
            ctx,
            r,
            page,
            Finish::items("symbol", raw, 0, 1).notes(notes),
        ));
    }
    let Some(name) = a.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ToolError::param("symbol", "pass `symbol` (an id) or `name`", &[]).with_scope(r.scope));
    };
    let mut filters = cerag_lexical::Filters {
        kinds,
        ..Default::default()
    };
    if let Some(p) = a.path.as_deref().filter(|p| !p.is_empty()) {
        let g = globset::GlobBuilder::new(p)
            .literal_separator(true)
            .build()
            .map_err(|e| ToolError::param("path", format!("invalid glob: {e}"), &[]))?;
        filters.paths = Some(
            globset::GlobSetBuilder::new()
                .add(g)
                .build()
                .map_err(|e| ToolError::param("path", e.to_string(), &[]))?,
        );
    }
    let sv = r.view.shards().map_err(ToolError::internal)?;
    let shards = &sv.0;
    filters.hidden = sv.1.clone();
    let limits = cerag_lexical::Limits {
        max_results: 200,
        ..Default::default()
    };
    let result = cerag_lexical::symbols(shards, name, &filters, &limits);
    let offset = resume(
        engine,
        "symbol",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let total = result.hits.len() as u64;
    for h in result.hits.iter().skip(offset as usize) {
        let Some(sym) = &h.symbol else { continue };
        let file = FileInfo {
            path: h.path.clone(),
            size: 0,
            classes: h.classes,
            language: h.language.clone(),
        };
        let facts = r.view.facts(&h.path).map_err(ToolError::internal)?;
        let found = facts.as_ref().and_then(|f| {
            f.outline
                .iter()
                .find(|s| s.qualified_name == sym.qualified && f.line_of(s.name_range.start) == sym.line)
                .map(|s| (f, s))
        });
        let mut it = match found {
            Some((f, s)) => symbol_item(&r.view, &file, f, s, a.detail),
            None => {
                let mut it = crate::common::item(
                    &r.view,
                    &h.path,
                    h.classes,
                    Data::Symbol {
                        id: visible(&crate::common::symbol_id(&h.path, &sym.qualified, 1)),
                        name: visible(&sym.name),
                        qualified: visible(&sym.qualified),
                        symbol_kind: sym.kind.name().into(),
                        signature: visible(&sym.signature),
                        visibility: sym.visibility.map(|v| format!("{v:?}").to_lowercase()),
                        doc: sym.summary.as_deref().map(visible),
                        path: visible(&h.path),
                        line: sym.line,
                        end_line: sym.end_line,
                        depth: 0,
                        language: h.language.clone(),
                        tier: h.tier,
                    },
                    sym.line,
                    sym.end_line,
                    None,
                    None,
                );
                it.id = Some(visible(&crate::common::symbol_id(&h.path, &sym.qualified, 1)));
                it
            }
        };
        it.score = Some(round_score(h.score));
        it.reason = Some(visible(&h.reason));
        if !page.push(it) {
            break;
        }
    }
    if total == 0 {
        notes.push(if a.path.is_some() || !a.kinds.is_empty() {
            "no symbol matches; relax the `path` or `kinds` filter".to_string()
        } else {
            "no symbol matches, including fuzzy ones; try `search` for the text, or check `index_status` for the language's tier".to_string()
        });
    } else {
        notes.push(GRAPH_NOTE.into());
    }
    if result.timed_out {
        notes.push("the lookup hit its time limit; results are partial".into());
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("symbol", raw, offset, total).notes(notes),
    ))
}
