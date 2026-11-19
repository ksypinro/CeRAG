//! `find_tools`: progressive disclosure (TOOL-062). In the `progressive` profile only the core tools and
//! this one are loaded; the other tools are found by a search over their names and descriptions, at
//! one of three detail levels: the name, the name with its description, or the full input schema. Any
//! tool found can then be called.

use super::{ToolDef, parse};
use crate::common::{Common, Finish, Page, finish, overhead};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, Item, ToolError};
use crate::schema::{common, enumeration, integer, object, string};
use cerag_core::trust::TrustClass;
use serde::Deserialize;
use serde_json::{Value, json};

/// The tool's name.
pub const NAME: &str = "find_tools";

pub(super) fn def() -> ToolDef {
    let mut props = vec![
        (
            "query",
            string("What you need to do; empty lists every tool not yet loaded."),
        ),
        (
            "detail",
            enumeration(
                "name, description, or schema (to call it).",
                &["name", "description", "schema"],
                "description",
            ),
        ),
        ("limit", integer("Tools to return.", 1, 20, 5)),
    ];
    props.extend(common(false));
    ToolDef {
        name: NAME,
        title: "Find tools",
        description: "Finds the tools that are not loaded yet (graph, impact, history, tests, context packs and \
more) by what you need to do, and returns their names, descriptions or full schemas. Call it when the \
loaded tools do not cover the task, then call the tool it returns. Example: {\"query\": \"who calls this \
function\", \"detail\": \"schema\"}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    query: String,
    #[serde(default = "description")]
    detail: String,
    #[serde(default = "five")]
    limit: usize,
    #[serde(flatten)]
    common: Common,
}

fn description() -> String {
    "description".into()
}

fn five() -> usize {
    5
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .map(|w| {
            let w = w.to_lowercase();
            // A light stem: `callers`/`calls`/`calling` meet at `call`.
            for suffix in ["ing", "ers", "er", "es", "s", "ed"] {
                if w.len() > suffix.len() + 3
                    && let Some(stem) = w.strip_suffix(suffix)
                {
                    return stem.to_string();
                }
            }
            w
        })
        .collect()
}

const STOP: &[&str] = &[
    "the", "and", "for", "with", "this", "that", "what", "which", "who", "how", "does", "from", "into",
    "are", "you", "your", "need", "want", "find", "tool", "show", "get", "give",
];

/// The tools a query asks for, best first: words shared with the name (counted three times), the
/// title (twice) and the description (once). Ties keep the tools' fixed order.
pub fn rank<'a>(defs: &'a [ToolDef], query: &str) -> Vec<(&'a ToolDef, usize)> {
    let q: Vec<String> = words(query)
        .into_iter()
        .filter(|w| !STOP.contains(&w.as_str()))
        .collect();
    let mut out: Vec<(&ToolDef, usize)> = defs
        .iter()
        .map(|d| {
            let name = words(&d.name.replace('_', " "));
            let title = words(d.title);
            let desc = words(d.description);
            let score = q
                .iter()
                .map(|w| {
                    3 * usize::from(name.contains(w))
                        + 2 * usize::from(title.contains(w))
                        + usize::from(desc.contains(w))
                })
                .sum();
            (d, score)
        })
        .collect();
    if !q.is_empty() {
        out.retain(|(_, s)| *s > 0);
    }
    out.sort_by_key(|x| std::cmp::Reverse(x.1));
    out
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let hidden: Vec<ToolDef> = super::definitions(super::Profile::Full)
        .into_iter()
        .filter(|d| !d.core)
        .collect();
    let ranked = rank(&hidden, &a.query);
    let (cap, cap_note) = a.common.cap();
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let total = ranked.len() as u64;
    for (d, score) in ranked.into_iter().take(a.limit) {
        let entry = match a.detail.as_str() {
            "name" => json!({ "name": d.name }),
            "schema" => json!({
                "name": d.name, "title": d.title, "description": d.description, "input_schema": d.input,
            }),
            _ => json!({ "name": d.name, "title": d.title, "description": d.description }),
        };
        if !page.push(Item {
            citation: format!("tool:{}", d.name),
            id: None,
            trust: TrustClass::System,
            class: Vec::new(),
            data: Data::Status { status: entry },
            score: (!a.query.is_empty()).then_some(score as f64),
            reason: None,
            project: None,
            licence: None,
        }) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items(NAME, raw, 0, total).notes(cap_note.into_iter().collect()),
    ))
}
