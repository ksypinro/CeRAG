//! `references`: the uses of a symbol, grouped by file, enclosing symbol or package (TOOL-020, BP-15).

use super::graph_common::{self, Lines, node_id};
use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ToolError, Use};
use crate::schema::{common, enumeration, integer, object, string, strings};
use crate::text::visible;
use cerag_link::{NodeKind, Tier, model::Rule};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("symbol", string("Symbol ID or file.")),
        ("name", serde_json::json!({"type": "string"})),
        (
            "roles",
            strings(
                "Use kinds.",
                Some(&[
                    "call",
                    "reference",
                    "import",
                    "instantiate",
                    "inherit",
                    "override",
                ]),
            ),
        ),
        (
            "min_tier",
            enumeration("Weakest tier.", &["resolved", "candidate", "exact"], "resolved"),
        ),
        (
            "group_by",
            enumeration("Grouping.", &["file", "symbol", "project"], "file"),
        ),
        ("limit", integer("Groups.", 1, 100, 20)),
    ];
    props.push(("show_hidden", crate::schema::boolean("Show shadowed edges.")));
    props.extend(common(true));
    super::ToolDef {
        name: "references",
        title: "Find usages",
        description: "Lists symbol uses by file, symbol or project with a role, tier and line. Use it to find calls, imports, references and subclasses before editing a symbol. Example: {\"symbol\": \"src/a.py#Store.add\"}",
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
    roles: Vec<String>,
    #[serde(default)]
    min_tier: Option<String>,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    group_by: Option<String>,
    #[serde(default = "twenty")]
    limit: usize,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn twenty() -> usize {
    20
}

/// Uses of a group kept in one result.
const USES_PER_GROUP: usize = 30;

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let kinds = graph_common::kinds_for_roles(&a.roles)?;
    let min = graph_common::min_tier(a.min_tier.as_deref())?;
    let group_by = a.group_by.clone().unwrap_or_else(|| "file".into());
    let r = engine.resolve(
        ctx,
        a.common.repo.as_deref(),
        a.common.ref_name.as_deref(),
        a.common.require_fresh,
    )?;
    let t = match graph_common::table(&r.view) {
        Ok(t) => t,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let targets = match graph_common::nodes(&t, a.symbol.as_deref(), a.name.as_deref()) {
        Ok(n) => n,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let offset = resume(
        engine,
        "references",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    // Incoming edges of the targets; a file also counts uses of what it defines at module level.
    let mut edges = Vec::new();
    let mut candidates_hidden = 0u32;
    for &n in &targets {
        for e in t.in_edges_with_hidden(n, a.show_hidden) {
            if !kinds.contains(&e.kind) || e.src == n {
                continue;
            }
            if e.tier < min {
                if min != Tier::Exact {
                    candidates_hidden += 1;
                }
                continue;
            }
            edges.push(e);
        }
    }
    edges.sort_by_key(|e| (std::cmp::Reverse(e.tier), e.file, e.line, e.start, e.src));
    if a.show_hidden && t.edges.tier.contains(&(Tier::Exact as u8)) {
        edges.dedup_by_key(|e| {
            (
                e.file,
                e.start,
                e.src,
                e.dst,
                e.kind,
                e.tier,
                e.rule == Rule::Observed,
            )
        });
    } else {
        edges.dedup_by_key(|e| (e.file, e.start, e.src, e.kind, e.rule == Rule::Observed));
    }
    // Group: resolved uses by the requested key; candidates in their own groups after them (GRA-011).
    let key = |e: &cerag_link::table::EdgeView| -> String {
        match group_by.as_str() {
            "symbol" => match t.node_kind(e.src) {
                NodeKind::File => t.files[e.file as usize].clone(),
                _ => node_id(&t, e.src),
            },
            "project" => match t.file_project(e.file) {
                "" => "(repository)".to_string(),
                p => p.to_string(),
            },
            _ => t.files[e.file as usize].clone(),
        }
    };
    let mut groups: BTreeMap<(bool, String), Vec<cerag_link::table::EdgeView>> = BTreeMap::new();
    for e in &edges {
        groups
            .entry((e.tier < Tier::Resolved, key(e)))
            .or_default()
            .push(*e);
    }
    let total = groups.len() as u64;
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if edges.iter().any(|e| e.rule == Rule::Observed) {
        notes.push(graph_common::OBSERVED_NOTE.into());
    }
    if targets.len() > 1 {
        notes.push(format!(
            "`{}` names {} symbols; uses of all of them are listed",
            visible(a.name.as_deref().unwrap_or("")),
            targets.len()
        ));
    }
    if candidates_hidden > 0 {
        notes.push(format!(
            "{candidates_hidden} candidate uses (name matches or dynamic dispatch) are not listed; pass min_tier=candidate"
        ));
    }
    notes.extend(graph_common::crossing_note(
        &t,
        &targets,
        edges.iter().map(|e| e.file),
    ));
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let mut lines = Lines::default();
    for ((candidate, group), es) in groups.into_iter().skip(offset as usize) {
        let first = es[0];
        let path = t.files[first.file as usize].clone();
        let classes = r.view.file(&path).ok().flatten().map(|f| f.classes).unwrap_or(0);
        let uses: Vec<Use> = es
            .iter()
            .take(USES_PER_GROUP)
            .map(|e| {
                let p = &t.files[e.file as usize];
                Use {
                    path: visible(p),
                    line: e.line,
                    role: graph_common::role(e.kind).into(),
                    tier: e.tier.name().into(),
                    evidence_kind: (e.rule == Rule::Observed).then(|| "observed".into()),
                    from: (t.node_kind(e.src) != NodeKind::File).then(|| node_id(&t, e.src)),
                    text: lines.get(&r.view, p, e.line),
                }
            })
            .collect();
        let (lo, hi) = (
            es.iter().map(|e| e.line).min().unwrap_or(1),
            es.iter().map(|e| e.line).max().unwrap_or(1),
        );
        let mut it = crate::common::item(
            &r.view,
            &path,
            classes,
            Data::References {
                group_by: if candidate {
                    format!("{group_by} (candidates)")
                } else {
                    group_by.clone()
                },
                group: visible(&group),
                count: es.len() as u32,
                uses,
            },
            lo,
            hi,
            None,
            None,
        );
        if es.len() > USES_PER_GROUP {
            it.reason = Some(format!("{} uses; the first {USES_PER_GROUP} are shown", es.len()));
        }
        if group_by != "project" {
            it.project = graph_common::project_name(&t, first.file);
        }
        if !page.push(it) {
            break;
        }
    }
    if total == 0 {
        notes.push(if candidates_hidden > 0 {
            "no resolved uses; candidate uses exist: pass min_tier=candidate".into()
        } else {
            "no uses in the graph; check the id, or `search` for textual mentions (the graph does not see reflection or string-keyed calls)".into()
        });
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("references", raw, offset, total).notes(notes),
    ))
}
