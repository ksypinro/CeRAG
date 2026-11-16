//! `search`: find code or text (TOOL-020, TOOL-050 to TOOL-053, TOOL-014).
//!
//! `auto` routes the query with router v0; other modes override the route. Several paths are fused with
//! reciprocal rank fusion; results at the same place are merged. Ties break by path and line.

use super::{parse, parse_kinds};
use crate::common::{Common, Finish, Page, finish, item, overhead, resume, snippet, symbol_id};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Detail, Envelope, Item, QueryClass, Route, ToolError};
use crate::router::{self, Path, Plan};
use crate::schema::{boolean, common, detail, enumeration, integer, object, string, strings};
use crate::text::visible;
use crate::view::{FileInfo, View};
use cerag_lexical::search::{class, class_factor};
use cerag_lexical::{Filters, Hit, Limits, Mode, SearchError};
use cerag_telemetry::recorder;
use serde::Deserialize;
use serde_json::{Value, json};

const MODES: &[&str] = &[
    "auto", "path", "literal", "regex", "symbol", "ranked", "semantic", "hybrid",
];
const EXCLUDE: &[&str] = &["test", "generated", "vendored", "docs"];

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("query", string("Name, path, exact text, regex or description.")),
        ("mode", enumeration("auto: by query shape.", MODES, "auto")),
        ("paths", strings("Path globs or project names.", None)),
        ("languages", strings("e.g. rust, python.", None)),
        ("exclude", strings("Classes to leave out.", Some(EXCLUDE))),
        ("kinds", strings("Symbol kinds, e.g. function.", None)),
        ("ignore_case", boolean("Any case.")),
        ("limit", integer("Results.", 1, 50, 10)),
        ("detail", detail()),
    ];
    props.extend(common(true));
    super::ToolDef {
        name: "search",
        title: "Find code or text",
        description: "Finds code and text with ranked line-numbered snippets. auto reads the query: paths, identifiers, quoted text and stack frames, regexes, or descriptions. Use it to locate code, then open. Example: {\"query\": \"handle_request\"}",
        input: object(props, &["query"]),
        core: true,
    }
}

#[derive(Deserialize)]
struct Args {
    query: String,
    #[serde(default = "auto")]
    mode: String,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    languages: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
    #[serde(default)]
    kinds: Vec<String>,
    #[serde(default)]
    ignore_case: bool,
    #[serde(default = "ten")]
    limit: usize,
    #[serde(default)]
    detail: Detail,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn auto() -> String {
    "auto".into()
}

fn ten() -> usize {
    10
}

/// Results fused across all pages; pages slice this list.
const FUSED_MAX: usize = 200;

/// The plan for an explicit mode.
fn explicit(mode: &str, q: &str) -> Plan {
    let (class, path) = match mode {
        "path" => (QueryClass::Path, Path::Path(q.to_string())),
        "literal" => (
            QueryClass::Literal,
            Path::Literal {
                text: q.to_string(),
                word: false,
            },
        ),
        "regex" => (QueryClass::Regex, Path::Regex(q.to_string())),
        "symbol" => (QueryClass::Identifier, Path::Symbol(q.to_string())),
        _ => (QueryClass::Concept, Path::Ranked(q.to_string())),
    };
    Plan {
        class,
        paths: vec![path],
        confident: true,
    }
}

fn path_passes(f: &FileInfo, filters: &Filters) -> bool {
    f.classes & cerag_classify::class::IGNORED == 0
        && filters.paths.as_ref().is_none_or(|g| g.is_match(&f.path))
        && (filters.languages.is_empty()
            || f.language.as_ref().is_some_and(|l| filters.languages.contains(l)))
        && f.classes & filters.exclude_classes == 0
}

/// Files whose path matches `q` (TOOL-050, Path route).
fn path_hits(files: &[FileInfo], q: &str, filters: &Filters) -> Vec<Hit> {
    let q = q.trim_start_matches("./").trim_end_matches('/').to_lowercase();
    let qbase = q.rsplit('/').next().unwrap_or(&q).to_string();
    let mut hits: Vec<Hit> = files
        .iter()
        .filter(|f| path_passes(f, filters))
        .filter_map(|f| {
            let p = f.path.to_lowercase();
            let base = p.rsplit('/').next().unwrap_or(&p);
            let (score, reason) = if p == q {
                (1.0, "path: exact")
            } else if p.ends_with(&format!("/{q}")) {
                (0.9, "path: suffix")
            } else if p.starts_with(&format!("{q}/")) {
                (0.8, "path: directory")
            } else if base == qbase {
                (0.75, "path: file name")
            } else if p.contains(&q) {
                (0.6, "path: contains")
            } else if !qbase.is_empty() && base.contains(&qbase) {
                (0.5, "path: name contains")
            } else {
                return None;
            };
            Some(Hit {
                path: f.path.clone(),
                blob: String::new(),
                language: f.language.clone(),
                tier: 3,
                classes: f.classes,
                start_line: 0,
                end_line: 0,
                match_lines: Vec::new(),
                score: score * class_factor(f.classes),
                reason: reason.into(),
                symbol: None,
                also_in: Vec::new(),
            })
        })
        .collect();
    hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
    hits.truncate(FUSED_MAX);
    hits
}

/// A stack frame's file, matched exactly or by the longest path suffix (frames often carry absolute
/// paths).
fn frame_hit(view: &View<'_>, files: &[FileInfo], fp: &str, line: u32) -> Option<Hit> {
    let fp = fp.trim_start_matches("./");
    let f = files
        .iter()
        .filter(|f| {
            f.path == fp || fp.ends_with(&format!("/{}", f.path)) || f.path.ends_with(&format!("/{fp}"))
        })
        .max_by_key(|f| (f.path.len(), std::cmp::Reverse(f.path.clone())))?;
    let total = view.line_count(&f.path).ok().flatten().unwrap_or(0);
    let line = line.min(total.max(1));
    Some(Hit {
        path: f.path.clone(),
        blob: String::new(),
        language: f.language.clone(),
        tier: 3,
        classes: f.classes,
        start_line: line.saturating_sub(3).max(1),
        end_line: (line + 3).min(total.max(line)),
        match_lines: vec![line],
        score: 1.0,
        reason: "stack frame".into(),
        symbol: None,
        also_in: Vec::new(),
    })
}

struct Ran {
    lists: Vec<(&'static str, Vec<Hit>)>,
    timed_out: bool,
}

fn run_plan(view: &View<'_>, plan: &Plan, filters: &Filters, ignore_case: bool) -> Result<Ran, ToolError> {
    let sv = view.shards().map_err(ToolError::internal)?;
    let shards = &sv.0;
    let limits = Limits {
        max_results: FUSED_MAX,
        ..Limits::default()
    };
    let mut files: Option<Vec<FileInfo>> = None;
    let mut lists = Vec::new();
    let mut timed_out = false;
    let pattern = |e: SearchError| ToolError::param("query", e.to_string(), &[]);
    for p in &plan.paths {
        let hits = match p {
            Path::Path(q) => {
                let fs = files.get_or_insert_with(|| view.files().unwrap_or_default());
                path_hits(fs, q, filters)
            }
            Path::Frame { path, line } => {
                let fs = files.get_or_insert_with(|| view.files().unwrap_or_default());
                frame_hit(view, fs, path, *line).into_iter().collect()
            }
            Path::Symbol(q) => cerag_lexical::symbols(shards, q, filters, &limits).hits,
            Path::Ranked(q) => cerag_lexical::ranked(shards, q, filters, &limits).hits,
            Path::Literal { text, word } => {
                let r = view
                    .with_text(|src| {
                        cerag_lexical::grep(
                            shards,
                            src,
                            text,
                            &Mode::Literal {
                                case_insensitive: ignore_case,
                                whole_word: *word,
                            },
                            filters,
                            &limits,
                        )
                    })
                    .map_err(pattern)?;
                timed_out |= r.timed_out;
                r.hits
            }
            Path::Regex(re) => {
                let r = view
                    .with_text(|src| {
                        cerag_lexical::grep(
                            shards,
                            src,
                            re,
                            &Mode::Regex {
                                case_insensitive: ignore_case,
                            },
                            filters,
                            &limits,
                        )
                    })
                    .map_err(pattern)?;
                timed_out |= r.timed_out;
                r.hits
            }
        };
        lists.push((p.name(), hits));
    }
    Ok(Ran { lists, timed_out })
}

fn overlaps(a: &Hit, b: &Hit) -> bool {
    a.path == b.path
        && ((a.start_line == 0 && b.start_line == 0)
            || (a.start_line > 0
                && b.start_line > 0
                && a.start_line <= b.end_line
                && b.start_line <= a.end_line))
}

/// Reciprocal rank fusion (k = 60). One list keeps its own order and scores.
fn fuse(lists: Vec<(&'static str, Vec<Hit>)>) -> Vec<Hit> {
    let non_empty: Vec<_> = lists.into_iter().filter(|(_, h)| !h.is_empty()).collect();
    if non_empty.len() <= 1 {
        return non_empty.into_iter().next().map(|(_, h)| h).unwrap_or_default();
    }
    let mut fused: Vec<(Hit, f64, Vec<&'static str>)> = Vec::new();
    for (name, hits) in non_empty {
        for (rank, h) in hits.into_iter().enumerate() {
            let s = 1.0 / (60.0 + rank as f64 + 1.0);
            match fused.iter_mut().find(|(f, _, _)| overlaps(f, &h)) {
                Some((f, score, via)) => {
                    *score += s;
                    if !via.contains(&name) {
                        via.push(name);
                    }
                    for m in h.match_lines {
                        if !f.match_lines.contains(&m) && m >= f.start_line && m <= f.end_line {
                            f.match_lines.push(m);
                        }
                    }
                    f.match_lines.sort_unstable();
                    if f.symbol.is_none() {
                        f.symbol = h.symbol;
                    }
                }
                None => fused.push((h, s, vec![name])),
            }
        }
    }
    let mut out: Vec<Hit> = fused
        .into_iter()
        .map(|(mut h, s, via)| {
            h.score = s * 60.0;
            if via.len() > 1 {
                h.reason = format!("{} · via {}", h.reason, via.join("+"));
            }
            h
        })
        .collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
    out.truncate(FUSED_MAX);
    out
}

/// Candidates kept per retrieval path in a decision record.
const RECORDED_CANDIDATES: usize = 50;
/// Fused results kept in a decision record.
const RECORDED_FUSED: usize = 100;

/// Hits as decision-record entries: where, the score and the rank. No file text.
fn places(hits: &[Hit], n: usize) -> Vec<Value> {
    hits.iter()
        .take(n)
        .enumerate()
        .map(|(rank, h)| {
            json!({
                "rank": rank + 1, "path": h.path, "start_line": h.start_line, "end_line": h.end_line,
                "score": (h.score * 1e6).round() / 1e6, "classes": h.classes,
            })
        })
        .collect()
}

fn hit_item(view: &View<'_>, h: &Hit, detail: Detail) -> Result<Item, ToolError> {
    let data = if h.start_line == 0 {
        Data::Location {
            path: visible(&h.path),
            start_line: 0,
            end_line: 0,
        }
    } else {
        snippet(view, &h.path, h.start_line, h.end_line, &h.match_lines, detail)?
    };
    let mut reason = h.reason.clone();
    if !h.also_in.is_empty() {
        reason.push_str(&format!(" · identical in {}", h.also_in.join(", ")));
    }
    let mut it = item(
        view,
        &h.path,
        h.classes,
        data,
        h.start_line,
        h.end_line,
        Some(h.score),
        Some(visible(&reason)),
    );
    // Project and licence on request (GRA-072, CON-040).
    if detail == Detail::Full {
        let graph = view.graph().ok().flatten();
        let p = graph.as_ref().and_then(|g| {
            g.projects
                .project_of(&h.path)
                .map(|i| &g.projects.projects[i as usize])
        });
        it.project = p.map(|p| visible(&p.name));
        it.licence = view
            .facts(&h.path)
            .ok()
            .flatten()
            .and_then(|f| f.licence)
            .or_else(|| p.and_then(|p| p.licence.clone()))
            .map(|l| visible(&l));
    }
    if let Some(sym) = &h.symbol {
        let nth = view
            .facts(&h.path)
            .ok()
            .flatten()
            .and_then(|f| {
                f.outline
                    .iter()
                    .find(|s| s.qualified_name == sym.qualified && f.line_of(s.name_range.start) == sym.line)
                    .map(|s| super::outline::nth_of(&f, s))
            })
            .unwrap_or(1);
        it.id = Some(visible(&symbol_id(&h.path, &sym.qualified, nth)));
    }
    Ok(it)
}

fn near_items(view: &View<'_>, hits: &[Hit]) -> Result<Vec<Item>, ToolError> {
    hits.iter()
        .take(3)
        .map(|h| hit_item(view, h, Detail::Locations))
        .collect()
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let query = a.query.trim().to_string();
    if query.is_empty() {
        return Err(ToolError::param("query", "`query` is empty", &[]));
    }
    let kinds = parse_kinds(&a.kinds)?;
    let r = recorder::stage("resolve", || {
        engine.resolve(
            ctx,
            a.common.repo.as_deref(),
            a.common.ref_name.as_deref(),
            a.common.require_fresh,
        )
    })?;
    let mut filters = Filters {
        languages: a.languages.clone(),
        kinds,
        ..Default::default()
    };
    for c in &a.exclude {
        filters.exclude_classes |= match c.as_str() {
            "test" => class::TEST,
            "generated" => class::GENERATED | class::MINIFIED,
            "vendored" => class::VENDORED,
            _ => class::DOCS,
        };
    }
    if !a.paths.is_empty() {
        // A project name (or root) stands for every file under the project's root (GRA-072).
        let graph = r.view.graph().ok().flatten();
        let mut globs: Vec<String> = Vec::new();
        for g in &a.paths {
            let projects = graph.as_ref().map(|t| t.projects.find(g)).unwrap_or_default();
            if projects.is_empty() || g.contains(['*', '?', '[']) {
                globs.push(g.clone());
            } else {
                for p in projects {
                    let root = &graph.as_ref().expect("found in it").projects.projects[p as usize].root;
                    globs.push(if root.is_empty() {
                        "**".into()
                    } else {
                        format!("{root}/**")
                    });
                }
            }
        }
        let mut b = globset::GlobSetBuilder::new();
        for g in &globs {
            b.add(
                globset::GlobBuilder::new(g)
                    .literal_separator(true)
                    .build()
                    .map_err(|e| ToolError::param("paths", format!("invalid glob: {e}"), &[]))?,
            );
        }
        filters.paths = Some(
            b.build()
                .map_err(|e| ToolError::param("paths", e.to_string(), &[]))?,
        );
    }
    filters.hidden = r.view.shards().map_err(ToolError::internal)?.1.clone();

    let mut notes = Vec::new();
    let overridden = a.mode != "auto";
    let plan = if overridden {
        explicit(&a.mode, &query)
    } else {
        router::route(&query)
    };
    if matches!(a.mode.as_str(), "semantic" | "hybrid") {
        notes.push("semantic retrieval was skipped: the dense index is not built; ranked keyword search (BM25F) ran instead".into());
    }
    let mut route_paths: Vec<String> = Vec::new();
    for p in &plan.paths {
        if !route_paths.iter().any(|n| n == p.name()) {
            route_paths.push(p.name().to_string());
        }
    }
    let route = Route {
        class: plan.class,
        paths: route_paths,
        confidence: if plan.confident { "high" } else { "low" }.into(),
        overridden,
    };
    recorder::decide("route", || {
        json!({
            "query": query,
            "mode": a.mode,
            "class": route.class,
            "paths": route.paths,
            "confident": plan.confident,
            "overridden": overridden,
            "filters": {
                "paths": a.paths, "languages": a.languages, "exclude": a.exclude, "kinds": a.kinds,
                "ignore_case": a.ignore_case,
            },
        })
    });
    let ran = recorder::stage("fetch", || run_plan(&r.view, &plan, &filters, a.ignore_case))?;
    if ran.timed_out {
        notes.push("the search hit its time limit; results are partial".into());
    }
    for (name, list) in &ran.lists {
        recorder::observe("search.candidates", &[("path", name)], list.len() as f64);
    }
    recorder::decide("candidates", || {
        json!({
            "timed_out": ran.timed_out,
            "lists": ran.lists.iter().map(|(name, list)| json!({
                "path": name, "count": list.len(), "top": places(list, RECORDED_CANDIDATES),
            })).collect::<Vec<_>>(),
        })
    });
    let hits = recorder::stage("fuse", || fuse(ran.lists));
    let total = hits.len() as u64;
    recorder::decide(
        "fused",
        || json!({ "count": total, "top": places(&hits, RECORDED_FUSED) }),
    );
    let offset = resume(
        engine,
        "search",
        raw,
        a.cursor.as_deref(),
        &r.view.generation_id(),
    )?;
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    recorder::stage("render", || -> Result<(), ToolError> {
        for h in hits.iter().skip(offset as usize) {
            if !page.push(hit_item(&r.view, h, a.detail)?) {
                break;
            }
        }
        Ok(())
    })?;
    recorder::decide("page", || {
        let shown = page.items.len();
        let rest: Vec<Hit> = hits.iter().skip(offset as usize + shown).cloned().collect();
        let stopped_by = if rest.is_empty() {
            "end"
        } else if shown >= a.limit {
            "limit"
        } else {
            "tokens"
        };
        json!({
            "offset": offset, "limit": a.limit, "cap_tokens": cap, "used_tokens": page.used(),
            "returned": places(&hits[(offset as usize).min(hits.len())..], shown),
            "omitted_count": rest.len(),
            "omitted": places(&rest, RECORDED_FUSED),
            "stopped_by": stopped_by,
        })
    });
    let mut near = Vec::new();
    if total == 0 {
        // Useful empty results (TOOL-014): near misses and one suggestion.
        let filtered =
            !a.paths.is_empty() || !a.languages.is_empty() || !a.exclude.is_empty() || !a.kinds.is_empty();
        if filtered {
            let open = Filters {
                hidden: filters.hidden.clone(),
                ..Default::default()
            };
            near = near_items(
                &r.view,
                &fuse(run_plan(&r.view, &plan, &open, a.ignore_case)?.lists),
            )?;
            let which = [
                ("paths", !a.paths.is_empty()),
                ("languages", !a.languages.is_empty()),
                ("exclude", !a.exclude.is_empty()),
                ("kinds", !a.kinds.is_empty()),
            ]
            .iter()
            .filter(|(_, on)| *on)
            .map(|(n, _)| format!("`{n}`"))
            .collect::<Vec<_>>()
            .join(", ");
            notes.push(if near.is_empty() {
                format!("no results; nothing matches without {which} either")
            } else {
                format!("no results with the filters; relax {which}: `near` lists matches without them")
            });
        }
        if near.is_empty() && !filtered && !a.ignore_case && plan.class != QueryClass::Concept {
            near = near_items(&r.view, &fuse(run_plan(&r.view, &plan, &filters, true)?.lists))?;
            if !near.is_empty() {
                notes.push(
                    "no exact-case matches; set `ignore_case`: `near` lists matches in other cases".into(),
                );
            }
        }
        if near.is_empty() && !filtered && !plan.paths.iter().all(|p| matches!(p, Path::Ranked(_))) {
            let ranked = explicit("ranked", &query);
            near = near_items(
                &r.view,
                &fuse(run_plan(&r.view, &ranked, &filters, a.ignore_case)?.lists),
            )?;
            if !near.is_empty() {
                notes.push(
                    "no matches on this route; try mode `ranked`: `near` lists ranked keyword matches".into(),
                );
            }
        }
        if near.is_empty() && !filtered {
            notes.push("no matches; check `index_status` to see what the index covers".into());
        }
    }
    let mut f = Finish::items("search", raw, offset, total).notes(notes);
    f.route = Some(route);
    f.near = near;
    Ok(finish(engine, ctx, r, page, f))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(path: &str, a: u32, b: u32, reason: &str) -> Hit {
        Hit {
            path: path.into(),
            blob: String::new(),
            language: None,
            tier: 1,
            classes: 0,
            start_line: a,
            end_line: b,
            match_lines: vec![a],
            score: 1.0,
            reason: reason.into(),
            symbol: None,
            also_in: Vec::new(),
        }
    }

    #[test]
    fn fusion_merges_places_and_breaks_ties_by_path() {
        let out = fuse(vec![
            ("symbol", vec![hit("b.rs", 1, 5, "def"), hit("a.rs", 1, 3, "def")]),
            (
                "literal",
                vec![hit("a.rs", 2, 2, "lit"), hit("c.rs", 9, 9, "lit")],
            ),
        ]);
        let order: Vec<&str> = out.iter().map(|h| h.path.as_str()).collect();
        assert_eq!(order, ["a.rs", "b.rs", "c.rs"]);
        assert!(out[0].reason.ends_with("via symbol+literal"));
        assert_eq!(out[0].match_lines, [1, 2]);
        // One list keeps its own order.
        let one = fuse(vec![
            ("ranked", vec![hit("z.rs", 1, 1, "x"), hit("a.rs", 1, 1, "y")]),
            ("symbol", vec![]),
        ]);
        assert_eq!(one[0].path, "z.rs");
    }

    #[test]
    fn path_matches_rank_exact_first() {
        let files: Vec<FileInfo> = [
            "src/server.rs",
            "src/server/mod.rs",
            "tests/server.rs",
            "docs/server.md",
        ]
        .iter()
        .map(|p| FileInfo {
            path: p.to_string(),
            size: 1,
            classes: if p.starts_with("tests") { class::TEST } else { 0 },
            language: None,
        })
        .collect();
        let hits = path_hits(&files, "src/server.rs", &Filters::default());
        assert_eq!(hits[0].path, "src/server.rs");
        let hits = path_hits(&files, "server.rs", &Filters::default());
        assert_eq!(hits[0].path, "src/server.rs");
        assert_eq!(hits.last().unwrap().path, "tests/server.rs", "test penalty");
    }
}
