//! `impact` v0: what a change to a symbol or file may affect (GRA-051, BP-16): the reverse closure over
//! uses, imports and the type hierarchy, the tests that reach any of it, and the owners of the affected
//! files, each with its tier and the connecting path.

use super::graph_common::{self, kind_name, min_tier, node_id};
use super::parse;
use super::tests_tool;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, ToolError};
use crate::schema::{common, enumeration, integer, object, string};
use crate::text::visible;
use cerag_link::traverse::{self, Direction, Limits};
use cerag_link::{EdgeKind, NodeKind, Tier};
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("symbol", string("Symbol id (path#Name) or file path.")),
        ("name", string("Symbol name, when there is no id.")),
        ("depth", integer("Steps.", 1, 5, 3)),
        (
            "min_tier",
            enumeration(
                "resolved keeps exact links only.",
                &["candidate", "resolved", "exact"],
                "candidate",
            ),
        ),
        ("limit", integer("Results.", 1, 200, 50)),
        ("project", string("Only results in this project (name or root).")),
    ];
    props.push((
        "show_hidden",
        crate::schema::boolean("Include lower-tier alternatives at exact occurrences."),
    ));
    props.extend(common(true));
    super::ToolDef {
        name: "impact",
        title: "Estimate change impact",
        description: "Estimates what a change to a symbol or file affects: affected tests, owners of affected files, then dependent code with the tier and connecting path of each. Use it before editing a widely used symbol or reviewing a change; tests lists only the tests, references only direct uses. Example: {\"symbol\": \"src/store.py#Store.save\", \"depth\": 2}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default = "three")]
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

fn three() -> u32 {
    3
}

fn fifty() -> usize {
    50
}

/// Nodes one impact traversal may reach (SEC-054).
const MAX_NODES: usize = 2_000;

const KINDS: [EdgeKind; 7] = [
    EdgeKind::Calls,
    EdgeKind::Instantiates,
    EdgeKind::References,
    EdgeKind::Imports,
    EdgeKind::Extends,
    EdgeKind::Implements,
    EdgeKind::Overrides,
];

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let min = match a.min_tier.as_deref() {
        None => Tier::Candidate,
        s => min_tier(s)?,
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
    let starts = match graph_common::nodes(&t, a.symbol.as_deref(), a.name.as_deref()) {
        Ok(n) => n,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    // A file stands for its symbols too; a type for its members.
    let start_set: Vec<u32> = tests_tool::expand(&t, &starts)
        .into_iter()
        .filter(|(n, w, _)| *w >= 0.9 || starts.contains(n))
        .map(|(n, _, _)| n)
        .collect();
    let lim = Limits {
        depth: a.depth.clamp(1, 5),
        nodes: MAX_NODES,
        time: Duration::from_millis(500),
        min_tier: min,
        show_hidden: a.show_hidden,
    };
    let tr = traverse::bfs(&t, &start_set, &KINDS, Direction::In, lim);
    let mut notes = Vec::new();
    if let Some(why) = tr.truncated {
        notes.push(match why {
            "depth" => format!(
                "the closure stopped at depth {}; more may be affected beyond it",
                lim.depth
            ),
            "nodes" => format!("the closure stopped at {MAX_NODES} nodes; the target is widely used"),
            _ => "the closure stopped at its time limit; lower `depth`".into(),
        });
    }
    // The connecting path of each reached node, back to the target.
    let mut via: HashMap<u32, (u32, EdgeKind)> = HashMap::new();
    for x in &tr.reached {
        let e = t.edge(x.via);
        via.insert(x.node, (e.dst, e.kind));
    }
    let chain = |n: u32| -> Vec<String> {
        let mut out = Vec::new();
        let mut cur = n;
        while let Some(&(prev, kind)) = via.get(&cur) {
            out.push(format!("{} {}", kind.name(), node_id(&t, prev)));
            cur = prev;
            if out.len() > 6 {
                break;
            }
        }
        out
    };
    // Tests: those reaching the target or any affected node, and test code in the closure itself.
    let mut targets: Vec<(u32, f64, String)> = tests_tool::expand(&t, &starts);
    let mut code = Vec::new();
    let mut direct_tests: Vec<tests_tool::Hit> = Vec::new();
    for x in &tr.reached {
        let in_test = t.tests.is_test_file(t.nodes.file[x.node as usize]);
        if in_test {
            if t.tests.is_case(x.node) {
                direct_tests.push(tests_tool::Hit {
                    node: x.node,
                    score: 0.0,
                    signals: vec![(0.0, format!("uses it at depth {} ({})", x.depth, x.tier.name()))],
                });
            }
            continue;
        }
        code.push(*x);
        let w = 0.5f64.powi(x.depth as i32) * if x.tier >= Tier::Resolved { 1.0 } else { 0.6 };
        targets.push((
            x.node,
            w,
            format!("through {} at depth {}", node_id(&t, x.node), x.depth),
        ));
    }
    // Grouped by tier (strongest first), then by depth.
    code.sort_by_key(|x| (std::cmp::Reverse(x.tier), x.depth, x.node));
    let scope = match graph_common::project_scope(&t, a.project.as_deref()) {
        Ok(s) => s,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let in_scope = |n: u32| {
        scope
            .as_ref()
            .is_none_or(|ps| graph_common::node_project(&t, n).is_some_and(|p| ps.contains(&p)))
    };
    // Affected projects: where the target and the dependent code are (GRA-051 lists projects).
    let mut affected: BTreeMap<String, u32> = BTreeMap::new();
    for n in start_set.iter().copied().chain(code.iter().map(|x| x.node)) {
        if let Some(p) = graph_common::project_name(&t, n) {
            *affected.entry(p).or_default() += 1;
        }
    }
    if scope.is_none()
        && let Some(n) = graph_common::crossing_note(&t, &starts, code.iter().map(|x| x.node))
    {
        notes.push(n);
    }
    code.retain(|x| in_scope(x.node));
    let mut tests = tests_tool::find(&t, &targets);
    if tr
        .reached
        .iter()
        .any(|x| t.edge(x.via).rule == cerag_link::model::Rule::Observed)
    {
        notes.push(graph_common::OBSERVED_NOTE.into());
    }
    if tests
        .iter()
        .any(|h| h.signals.iter().any(|(_, s)| s.starts_with("reported ")))
    {
        notes.push(graph_common::COVERAGE_NOTE.into());
    }
    for d in direct_tests {
        match tests.iter_mut().find(|h| h.node == d.node) {
            Some(h) => h.signals.extend(d.signals),
            None => tests.push(tests_tool::Hit { score: 0.5, ..d }),
        }
    }
    tests.retain(|h| in_scope(h.node));
    // Owners of the affected files, the target's included.
    let mut files: Vec<u32> = start_set
        .iter()
        .chain(code.iter().map(|x| &x.node))
        .map(|&n| t.nodes.file[n as usize])
        .collect();
    files.sort_unstable();
    files.dedup();
    let mut owners: BTreeMap<String, (u32, String, u32)> = BTreeMap::new();
    let mut unowned = 0;
    for &f in &files {
        match t.owners_of(f) {
            Some((rule, names)) if !names.is_empty() => {
                for o in names {
                    let e = owners
                        .entry(o.to_string())
                        .or_insert((0, rule.source.clone(), rule.line));
                    e.0 += 1;
                }
            }
            _ => unowned += 1,
        }
    }
    if t.ownership.rules.is_empty() {
        notes.push("no CODEOWNERS or OWNERS file was indexed, so owners are unknown".into());
    } else if unowned > 0 {
        notes.push(format!("{unowned} affected files have no owner"));
    }
    let mut owner_list: Vec<(String, u32, String, u32)> = owners
        .into_iter()
        .map(|(o, (n, src, line))| (o, n, src, line))
        .collect();
    owner_list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let owners_of = |file: u32| -> Vec<String> {
        t.owners_of(file)
            .map(|(_, o)| o.into_iter().map(visible).collect())
            .unwrap_or_default()
    };
    notes.push(format!(
        "{} tests, {} owners and {} dependent symbols or files in {} projects; tests first, then owners, then code by tier and depth",
        tests.len(),
        owner_list.len(),
        code.len(),
        affected.len()
    ));
    if min == Tier::Candidate && code.iter().any(|x| x.tier < Tier::Resolved) {
        notes.push("candidate steps are name matches or dynamic dispatch; pass min_tier=resolved for exact links only".into());
    }
    let offset = resume(
        engine,
        "impact",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let total = (tests.len() + owner_list.len() + code.len()) as u64;
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    let mut items = tests
        .iter()
        .map(|h| tests_tool::test_item(&r.view, &t, h))
        .chain(owner_list.iter().map(|(o, n, src, line)| {
            // Ownership files are repository content.
            let classes = r.view.file(src).ok().flatten().map(|f| f.classes).unwrap_or(0);
            crate::common::item(
                &r.view,
                src,
                classes,
                Data::Owner {
                    owner: visible(o),
                    files: *n,
                    rule: visible(&format!("{src}:{line}")),
                },
                *line,
                *line,
                None,
                None,
            )
        }))
        .chain(code.iter().map(|x| {
            let n = x.node;
            let path = t.node_path(n).to_string();
            let line = t.nodes.line[n as usize];
            let classes = r.view.file(&path).ok().flatten().map(|f| f.classes).unwrap_or(0);
            let mut it = crate::common::item(
                &r.view,
                &path,
                classes,
                Data::Impact {
                    id: node_id(&t, n),
                    name: visible(&t.nodes.name[n as usize]),
                    node_kind: kind_name(&t, n),
                    path: visible(&path),
                    line,
                    depth: x.depth,
                    tier: x.tier.name().into(),
                    via: chain(n),
                    owners: owners_of(t.nodes.file[n as usize]),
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
            it
        }))
        .skip(offset as usize);
    for it in items.by_ref() {
        if !page.push(it) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("impact", raw, offset, total).notes(notes),
    ))
}
