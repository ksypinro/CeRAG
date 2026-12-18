//! Shared parts of the graph tools (BP-15): finding the nodes a call names, naming nodes the way the
//! other tools do, and reading the source lines of uses.

use crate::common::{closest, parse_symbol_id, symbol_id};
use crate::envelope::{ErrorCode, ToolError};
use crate::text::visible;
use crate::view::View;
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};
use std::collections::HashMap;
use std::sync::Arc;

pub(crate) const COVERAGE_NOTE: &str =
    "Coverage is reported by a test process or CI source and is unverified.";

pub(crate) const OBSERVED_NOTE: &str = "An observed edge proves existence, not completeness.";

/// The note when a view has no graph.
pub const NO_GRAPH: &str = "this answer has no graph: a live scan has none, and generations indexed before BP-14 have none; run `cerag index` (or `cerag watch`) to build it";

/// The link table of the view, or an `unavailable` error.
pub fn table(view: &View<'_>) -> Result<Arc<LinkTable>, ToolError> {
    match view.graph().map_err(ToolError::internal)? {
        Some(t) => Ok(t),
        None => Err(ToolError::new(ErrorCode::Unavailable, NO_GRAPH)),
    }
}

/// A node's id as the other tools write it: `path#qualified` (with `~N` for the N-th of that name in
/// the file), or the path of a file.
pub fn node_id(t: &LinkTable, n: u32) -> String {
    let path = t.node_path(n);
    match t.node_kind(n) {
        NodeKind::File => visible(path),
        NodeKind::Symbol(_) => {
            let q = &t.nodes.qualified[n as usize];
            let file = t.nodes.file[n as usize];
            let nth = (t.files.len() as u32..n)
                .filter(|&m| t.nodes.file[m as usize] == file && t.nodes.qualified[m as usize] == *q)
                .count()
                + 1;
            visible(&symbol_id(path, q, nth))
        }
    }
}

/// A node's kind as text: `file` or the symbol kind.
pub fn kind_name(t: &LinkTable, n: u32) -> String {
    match t.node_kind(n) {
        NodeKind::File => "file".into(),
        NodeKind::Symbol(k) => k.name().into(),
    }
}

/// The nodes a call names: a symbol id (`path#Name`), a file path, or a `name`.
pub fn nodes(t: &LinkTable, symbol: Option<&str>, name: Option<&str>) -> Result<Vec<u32>, ToolError> {
    if let Some(s) = symbol
        .map(|s| s.trim().trim_start_matches("./"))
        .filter(|s| !s.is_empty())
    {
        if let Some((path, q, nth)) = parse_symbol_id(s) {
            let file = t.find(&cerag_link::model::file_key(path));
            let in_file: Vec<u32> = match file {
                Some(f) => (t.files.len() as u32..t.len() as u32)
                    .filter(|&n| t.nodes.file[n as usize] == t.nodes.file[f as usize])
                    .collect(),
                None => Vec::new(),
            };
            let hits: Vec<u32> = in_file
                .iter()
                .copied()
                .filter(|&n| t.nodes.qualified[n as usize] == q)
                .collect();
            if let Some(&n) = hits.get(nth - 1) {
                return Ok(vec![n]);
            }
            let mut e = ToolError::new(
                ErrorCode::NotFound,
                if file.is_none() {
                    format!("no file `{path}` in the graph; check the path with `tree`")
                } else {
                    format!(
                        "no symbol `{q}` in `{path}`; ids come from `symbol`, `outline` or `search` results"
                    )
                },
            );
            e.parameter = Some("symbol".into());
            let names: Vec<&str> = in_file
                .iter()
                .map(|&n| t.nodes.qualified[n as usize].as_str())
                .collect();
            e.accepted = closest(q, names, 5)
                .into_iter()
                .map(|q| visible(&symbol_id(path, q, 1)))
                .collect();
            return Err(e);
        }
        // A path, possibly a citation (`path:3-9@commit`).
        let path = s.split('@').next().unwrap_or(s);
        let path = match path.rsplit_once(':') {
            Some((p, range)) if range.chars().all(|c| c.is_ascii_digit() || c == '-') => p,
            _ => path,
        };
        return match t.find(&cerag_link::model::file_key(path)) {
            Some(n) => Ok(vec![n]),
            None => Err(ToolError::param(
                "symbol",
                format!(
                    "`{}` is neither a symbol id (path#Name) nor an indexed file",
                    visible(s)
                ),
                &[],
            )),
        };
    }
    let Some(name) = name.map(str::trim).filter(|s| !s.is_empty()) else {
        return Err(ToolError::param(
            "symbol",
            "pass `symbol` (an id or a path) or `name`",
            &[],
        ));
    };
    let hits: Vec<u32> = t
        .find_name(name)
        .into_iter()
        .filter(|&n| t.node_kind(n) != NodeKind::File)
        .collect();
    if hits.is_empty() {
        let mut e = ToolError::new(
            ErrorCode::NotFound,
            format!(
                "no symbol named `{}`; try `symbol` with a fuzzy name, or `search`",
                visible(name)
            ),
        );
        e.parameter = Some("name".into());
        return Err(e);
    }
    if hits.len() > 8 {
        let mut e = ToolError::param(
            "name",
            format!(
                "`{}` names {} symbols; pass one of their ids as `symbol`",
                visible(name),
                hits.len()
            ),
            &[],
        );
        e.accepted = hits.iter().take(10).map(|&n| node_id(t, n)).collect();
        return Err(e);
    }
    Ok(hits)
}

/// How much a node is used: resolved uses, distinct resolved callers, candidate uses.
pub fn uses_of(t: &LinkTable, n: u32) -> crate::envelope::SymbolUses {
    let mut u = crate::envelope::SymbolUses {
        references: 0,
        callers: 0,
        candidates: 0,
    };
    let mut callers = std::collections::BTreeSet::new();
    for e in t.in_edges(n) {
        if !e.kind.is_use() || e.src == n {
            continue;
        }
        if e.tier >= Tier::Resolved {
            u.references += 1;
            if matches!(e.kind, EdgeKind::Calls | EdgeKind::Instantiates) {
                callers.insert(e.src);
            }
        } else {
            u.candidates += 1;
        }
    }
    u.callers = callers.len() as u32;
    u
}

/// The role a use plays, from the edge kind.
pub fn role(kind: EdgeKind) -> &'static str {
    match kind {
        EdgeKind::Calls => "call",
        EdgeKind::Instantiates => "instantiate",
        EdgeKind::Imports => "import",
        EdgeKind::Extends | EdgeKind::Implements => "inherit",
        EdgeKind::Overrides => "override",
        _ => "reference",
    }
}

/// Edge kinds for the `roles` of a `references` call.
pub fn kinds_for_roles(roles: &[String]) -> Result<Vec<EdgeKind>, ToolError> {
    const ALL: [&str; 6] = [
        "call",
        "reference",
        "import",
        "instantiate",
        "inherit",
        "override",
    ];
    if roles.is_empty() {
        return Ok(vec![
            EdgeKind::Calls,
            EdgeKind::Instantiates,
            EdgeKind::References,
            EdgeKind::Imports,
            EdgeKind::Extends,
            EdgeKind::Implements,
            EdgeKind::Overrides,
        ]);
    }
    let mut out = Vec::new();
    for r in roles {
        out.extend(match r.as_str() {
            "call" => vec![EdgeKind::Calls],
            "reference" => vec![EdgeKind::References],
            "import" => vec![EdgeKind::Imports],
            "instantiate" => vec![EdgeKind::Instantiates],
            "inherit" => vec![EdgeKind::Extends, EdgeKind::Implements],
            "override" => vec![EdgeKind::Overrides],
            other => {
                return Err(ToolError::param(
                    "roles",
                    format!("unknown role `{}`", visible(other)),
                    &ALL,
                ));
            }
        });
    }
    Ok(out)
}

/// Parses `min_tier`: `resolved` (default) or `candidate`.
pub fn min_tier(s: Option<&str>) -> Result<Tier, ToolError> {
    match s.unwrap_or("resolved") {
        "resolved" => Ok(Tier::Resolved),
        "exact" => Ok(Tier::Exact),
        "candidate" => Ok(Tier::Candidate),
        "inferred" => Ok(Tier::Inferred),
        other => Err(ToolError::param(
            "min_tier",
            format!("unknown tier `{}`", visible(other)),
            &["resolved", "candidate", "exact", "inferred"],
        )),
    }
}

/// Source lines of files, read once per file through `ContentView` (redacted, display-safe).
#[derive(Default)]
pub struct Lines(HashMap<String, Option<Vec<String>>>);

impl Lines {
    /// Line `line` (1-based) of `path`, trimmed and at most 200 characters; `None` when withheld.
    pub fn get(&mut self, view: &View<'_>, path: &str, line: u32) -> Option<String> {
        let lines = self
            .0
            .entry(path.to_string())
            .or_insert_with(|| match view.render(path, None) {
                Ok(cerag_catalog::Rendered::Text(t)) => Some(t.lines().map(String::from).collect()),
                _ => None,
            });
        let l = lines.as_ref()?.get(line.checked_sub(1)? as usize)?.trim();
        Some(visible(&l.chars().take(200).collect::<String>()))
    }
}

/// The project of a node's file, as an index into the table's project graph (GRA-072).
pub fn node_project(t: &LinkTable, n: u32) -> Option<u32> {
    t.project_index(t.nodes.file[n as usize])
}

/// The project name of a node's file, display-safe.
pub fn project_name(t: &LinkTable, n: u32) -> Option<String> {
    node_project(t, n).map(|p| visible(&t.projects.projects[p as usize].name))
}

/// The projects a `project` argument names, or `None` without one. An unknown name is an error that
/// lists the projects (GRA-072).
pub fn project_scope(t: &LinkTable, project: Option<&str>) -> Result<Option<Vec<u32>>, ToolError> {
    let Some(p) = project.map(str::trim).filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    let found = t.projects.find(p);
    if found.is_empty() {
        let names: Vec<&str> = t.projects.projects.iter().map(|x| x.name.as_str()).collect();
        let mut e = ToolError::param(
            "project",
            format!("no project named `{}`; `repo_map` lists the projects", visible(p)),
            &[],
        );
        e.accepted = closest(p, names, 8).into_iter().map(visible).collect();
        return Err(e);
    }
    Ok(Some(found))
}

/// A note when results lie in other projects than the start's (GRA-072), with how many.
pub fn crossing_note(t: &LinkTable, starts: &[u32], results: impl Iterator<Item = u32>) -> Option<String> {
    if t.projects.projects.is_empty() {
        return None;
    }
    let home: std::collections::BTreeSet<Option<u32>> = starts.iter().map(|&s| node_project(t, s)).collect();
    let mut total = 0;
    let mut other = std::collections::BTreeSet::new();
    for n in results {
        let p = node_project(t, n);
        if !home.contains(&p) {
            total += 1;
            other.insert(p);
        }
    }
    (total > 0).then(|| {
        format!(
            "{total} results are in {} other project{} than the target's; each result names its project",
            other.len(),
            if other.len() == 1 { "" } else { "s" }
        )
    })
}
