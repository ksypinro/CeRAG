//! `graph`: traverse relationships from a symbol or file (TOOL-020, GRA-036, SEC-054, BP-15).

use super::graph_common::{self, kind_name, node_id};
use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ToolError};
use crate::schema::{common, enumeration, integer, object, string};
use crate::text::visible;
use cerag_link::traverse::{self, Direction, Limits};
use cerag_link::{EdgeKind, NodeKind, Tier};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

const RELATIONS: [&str; 14] = [
    "callers",
    "callees",
    "supertypes",
    "subtypes",
    "overrides",
    "implementations",
    "imports",
    "imported_by",
    "services",
    "service_users",
    "data_flow",
    "data_sources",
    "taints",
    "tainted_by",
];

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("symbol", string("Symbol id (path#Name) or file path.")),
        ("name", string("Symbol name, when there is no id.")),
        ("relation", enumeration("What to follow.", &RELATIONS, "callers")),
        ("depth", integer("Steps.", 1, 5, 1)),
        (
            "min_tier",
            enumeration(
                "candidate adds name matches; inferred adds model and analyser guesses.",
                &["resolved", "candidate", "exact", "inferred"],
                "resolved",
            ),
        ),
        ("limit", integer("Nodes.", 1, 200, 50)),
        ("project", string("Only nodes in this project (name or root).")),
    ];
    props.push((
        "show_hidden",
        crate::schema::boolean("Include lower-tier alternatives at exact occurrences."),
    ));
    props.extend(common(true));
    super::ToolDef {
        name: "graph",
        title: "Traverse relationships",
        description: "Follows the code graph from a symbol or file: callers, callees, supertypes, subtypes, overrides, implementations, imports or imported_by, with the tier and evidence of each step. Use it to trace call chains and hierarchies; references lists every use of one symbol. Example: {\"symbol\": \"src/a.py#Store.add\", \"relation\": \"callers\", \"depth\": 2}",
        input: object(props, &["relation"]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    name: Option<String>,
    relation: String,
    #[serde(default = "one")]
    depth: u32,
    #[serde(default)]
    min_tier: Option<String>,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default = "fifty")]
    limit: usize,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn one() -> u32 {
    1
}

fn fifty() -> usize {
    50
}

/// Nodes one traversal may reach before it stops (SEC-054).
const MAX_NODES: usize = 2_000;

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let service = matches!(
        a.relation.as_str(),
        "services" | "service_users" | "data_flow" | "data_sources" | "taints" | "tainted_by"
    );
    let min = if service && a.min_tier.is_none() {
        Tier::Inferred
    } else {
        graph_common::min_tier(a.min_tier.as_deref())?
    };
    let (dir, kinds): (Direction, Vec<EdgeKind>) = match a.relation.as_str() {
        "callers" => (Direction::In, vec![EdgeKind::Calls, EdgeKind::Instantiates]),
        "callees" => (Direction::Out, vec![EdgeKind::Calls, EdgeKind::Instantiates]),
        "supertypes" => (Direction::Out, vec![EdgeKind::Extends, EdgeKind::Implements]),
        "subtypes" => (Direction::In, vec![EdgeKind::Extends, EdgeKind::Implements]),
        "overrides" => (Direction::Out, vec![EdgeKind::Overrides]),
        "implementations" => (
            Direction::In,
            vec![EdgeKind::Overrides, EdgeKind::Implements, EdgeKind::Extends],
        ),
        "imports" => (Direction::Out, vec![EdgeKind::Imports]),
        "imported_by" => (Direction::In, vec![EdgeKind::Imports]),
        "services" | "service_users" => (
            if a.relation == "services" {
                Direction::Out
            } else {
                Direction::In
            },
            vec![
                EdgeKind::Service,
                EdgeKind::Binding,
                EdgeKind::Configures,
                EdgeKind::DataStore,
                EdgeKind::TestSupport,
                EdgeKind::Defines,
            ],
        ),
        "data_flow" => (Direction::Out, vec![EdgeKind::FlowsTo]),
        "data_sources" => (Direction::In, vec![EdgeKind::FlowsTo]),
        "taints" => (Direction::Out, vec![EdgeKind::Taints]),
        "tainted_by" => (Direction::In, vec![EdgeKind::Taints]),
        other => {
            return Err(ToolError::param(
                "relation",
                format!("unknown relation `{}`", visible(other)),
                &RELATIONS,
            ));
        }
    };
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
    let mut starts = match graph_common::nodes(&t, a.symbol.as_deref(), a.name.as_deref()) {
        Ok(n) => n,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    // Imports are between files and imported symbols: a symbol also stands for its file.
    if matches!(a.relation.as_str(), "imports" | "imported_by") {
        let extra: Vec<u32> = starts
            .iter()
            .filter(|&&n| t.node_kind(n) != NodeKind::File)
            .filter_map(|&n| t.find(&cerag_link::model::file_key(t.node_path(n))))
            .filter(|f| a.relation == "imports" || !starts.contains(f))
            .collect();
        if a.relation == "imports" {
            starts = extra
                .into_iter()
                .chain(
                    starts
                        .iter()
                        .copied()
                        .filter(|&n| t.node_kind(n) == NodeKind::File),
                )
                .collect();
        } else {
            starts.extend(extra);
        }
        starts.sort();
        starts.dedup();
    }
    let lim = Limits {
        depth: a.depth.clamp(1, 5),
        nodes: MAX_NODES,
        time: Duration::from_millis(500),
        min_tier: min,
        show_hidden: a.show_hidden,
    };
    let scope = match graph_common::project_scope(&t, a.project.as_deref()) {
        Ok(s) => s,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let mut tr = traverse::bfs(&t, &starts, &kinds, dir, lim);
    let crossing = graph_common::crossing_note(&t, &starts, tr.reached.iter().map(|x| x.node));
    if let Some(ps) = &scope {
        tr.reached
            .retain(|x| graph_common::node_project(&t, x.node).is_some_and(|p| ps.contains(&p)));
    }
    let offset = resume(engine, "graph", raw, a.cursor.as_deref(), &r.view.generation_id())?;
    let total = tr.reached.len() as u64;
    let (cap, cap_note) = a.common.cap();
    let mut notes: Vec<String> = cap_note.into_iter().collect();
    if tr
        .reached
        .iter()
        .any(|x| t.edge(x.via).rule == cerag_link::model::Rule::Observed)
    {
        notes.push(graph_common::OBSERVED_NOTE.into());
    }
    if scope.is_none() {
        notes.extend(crossing);
    }
    if let Some(why) = tr.truncated {
        notes.push(match why {
            "depth" => format!(
                "the traversal stopped at depth {}; more lies beyond: raise `depth` (at most 5)",
                lim.depth
            ),
            "nodes" => {
                format!("the traversal stopped at {MAX_NODES} nodes; narrow the start or lower `depth`")
            }
            _ => "the traversal stopped at its time limit; lower `depth`".into(),
        });
    }
    if min == Tier::Resolved {
        let wider = traverse::bfs(
            &t,
            &starts,
            &kinds,
            dir,
            Limits {
                min_tier: Tier::Candidate,
                ..lim
            },
        );
        let extra = wider.reached.len().saturating_sub(tr.reached.len());
        if extra > 0 {
            notes.push(format!(
                "{extra} more nodes are reachable through candidate edges (name matches, dynamic dispatch); pass min_tier=candidate"
            ));
        }
    }
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for reached in tr.reached.iter().skip(offset as usize) {
        let n = reached.node;
        let e = t.edge(reached.via);
        let path = t.node_path(n).to_string();
        let line = t.nodes.line[n as usize];
        let classes = r.view.file(&path).ok().flatten().map(|f| f.classes).unwrap_or(0);
        let mut it = crate::common::item(
            &r.view,
            &path,
            classes,
            Data::GraphNode {
                id: node_id(&t, n),
                name: visible(&t.nodes.name[n as usize]),
                node_kind: kind_name(&t, n),
                path: visible(&path),
                line,
                depth: reached.depth,
                relation: e.kind.name().into(),
                tier: reached.tier.name().into(),
                evidence_kind: (e.rule == cerag_link::model::Rule::Observed).then(|| "observed".into()),
                evidence: visible(&format!("{}:{}", t.files[e.file as usize], e.line)),
            },
            line,
            line,
            None,
            None,
        );
        if t.node_kind(n) != NodeKind::File {
            it.id = Some(node_id(&t, n));
        }
        it.project = graph_common::project_name(&t, n);
        if !page.push(it) {
            break;
        }
    }
    if total == 0 {
        notes.push(format!(
            "nothing reached by `{}`; check the relation (callers of a function, subtypes of a class), or try min_tier=candidate",
            a.relation
        ));
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("graph", raw, offset, total).notes(notes),
    ))
}
