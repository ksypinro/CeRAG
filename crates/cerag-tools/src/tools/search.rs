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
/// Hits taken from each generated field (BP-53).
const DERIVED_MAX: usize = 50;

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
        "semantic" | "hybrid" => {
            let dense = |space| Path::Dense {
                query: q.to_string(),
                space,
            };
            let mut paths = Vec::new();
            if mode == "hybrid" {
                paths.push(Path::Ranked(q.to_string()));
            }
            paths.push(dense(crate::router::Space::Code));
            paths.push(dense(crate::router::Space::Text));
            if mode == "hybrid" {
                paths.push(Path::Expanded(q.to_string()));
            }
            return Plan {
                class: QueryClass::Concept,
                paths,
                confident: true,
            };
        }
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

/// Hits from a generated field (BP-53), kept only where the file still has the cited blob (INC-096)
/// and passes the filters. The generated text itself is never returned: results show the code.
fn generated_hits(
    view: &View<'_>,
    index: &cerag_derived::index::TextIndex,
    query: &str,
    filters: &Filters,
    field: &str,
) -> Vec<Hit> {
    let reason = if field == "described" {
        "description: generated, cites this code"
    } else {
        "summary: generated, cites this file"
    };
    // One catalog lookup per distinct file; hits past `DERIVED_MAX` add little under RRF (k = 60).
    let mut files: std::collections::HashMap<String, Option<(FileInfo, String)>> =
        std::collections::HashMap::new();
    index
        .search(query, DERIVED_MAX)
        .into_iter()
        .filter_map(|(score, t)| {
            let (f, blob) = files
                .entry(t.path.clone())
                .or_insert_with(|| view.file_and_blob(&t.path).ok().flatten())
                .clone()?;
            if blob != t.blob {
                return None;
            }
            path_passes(&f, filters).then(|| Hit {
                path: t.path.clone(),
                blob: t.blob.clone(),
                language: f.language.clone(),
                tier: 3,
                classes: f.classes,
                start_line: t.start_line,
                end_line: t.end_line,
                match_lines: Vec::new(),
                score: score * class_factor(f.classes),
                reason: reason.into(),
                symbol: None,
                also_in: Vec::new(),
            })
        })
        .collect()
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
    /// Why a path did not run (dense retrieval unavailable).
    notes: Vec<String>,
    /// Identifiers the query was expanded with (TOOL-055).
    expansion: Vec<String>,
}

/// Words that carry no meaning for expansion.
const STOP: [&str; 24] = [
    "the", "and", "for", "that", "this", "with", "from", "where", "what", "when", "which", "does", "how",
    "are", "is", "into", "code", "find", "about", "there", "who", "why", "all", "any",
];

/// Identifiers of the repository that contain a query word as a subtoken or abbreviation (TOOL-055):
/// at most two per word and eight in all.
fn expansion(shards: &[cerag_lexical::Shard], q: &str, filters: &Filters) -> Vec<String> {
    let limits = Limits {
        max_results: 6,
        ..Limits::default()
    };
    let mut out: Vec<String> = Vec::new();
    for w in q
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .map(str::to_lowercase)
        .filter(|w| w.len() >= 3 && !STOP.contains(&w.as_str()))
    {
        let mut taken = 0;
        for h in cerag_lexical::symbols(shards, &w, filters, &limits).hits {
            let Some(sym) = h.symbol else { continue };
            let name = sym.name;
            if name.to_lowercase() != w && !out.contains(&name) {
                out.push(name);
                taken += 1;
            }
            if taken == 2 {
                break;
            }
        }
        if out.len() >= 8 {
            break;
        }
    }
    out.truncate(8);
    out
}

/// Identifiers kept from a long text for the `salient` path.
const SALIENT_TERMS: usize = 24;

/// A long text's identifiers that are rarest in this repository and present in it: inverse document
/// frequency, weighted by how often the text repeats the identifier (RET-064). Words of one or two
/// letters, stop words and language keywords are left out.
fn salient_terms(shards: &[cerag_lexical::Shard], text: &str, k: usize) -> Vec<String> {
    let n: f64 = shards.iter().map(|s| s.docs.len()).sum::<usize>() as f64;
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (_, id) in cerag_lexical::tokenize::identifiers(text) {
        let w = id.to_lowercase();
        if w.len() < 3 || STOP.contains(&w.as_str()) || cerag_lexical::tokenize::is_keyword(&w) {
            continue;
        }
        *seen.entry(w).or_default() += 1;
    }
    let mut scored: Vec<(f64, String)> = seen
        .into_iter()
        .filter_map(|(w, count)| {
            let df: u32 = shards.iter().map(|s| s.df(&w)).sum();
            (df > 0).then(|| {
                let idf = (1.0 + (n - f64::from(df) + 0.5) / (f64::from(df) + 0.5)).ln();
                (idf * (1.0 + (count as f64).ln()), w)
            })
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(k).map(|(_, w)| w).collect()
}

fn run_plan(
    view: &View<'_>,
    plan: &Plan,
    filters: &Filters,
    ignore_case: bool,
    dense: Option<&crate::dense::Dense<'_>>,
) -> Result<Ran, ToolError> {
    let sv = view.shards().map_err(ToolError::internal)?;
    let shards = &sv.0;
    let limits = Limits {
        max_results: FUSED_MAX,
        ..Limits::default()
    };
    let mut files: Option<Vec<FileInfo>> = None;
    let mut lists = Vec::new();
    let mut timed_out = false;
    let mut notes = Vec::new();
    let mut expanded = Vec::new();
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
            Path::Salient(q) => {
                let terms = salient_terms(shards, q, SALIENT_TERMS);
                if terms.is_empty() {
                    Vec::new()
                } else {
                    cerag_lexical::ranked(shards, &terms.join(" "), filters, &limits).hits
                }
            }
            Path::Expanded(q) => {
                expanded = expansion(shards, q, filters);
                if expanded.is_empty() {
                    Vec::new()
                } else {
                    cerag_lexical::ranked(shards, &expanded.join(" "), filters, &limits).hits
                }
            }
            Path::Dense { query, space } => {
                let Some(d) = dense else { continue };
                let fs = files.get_or_insert_with(|| view.files().unwrap_or_default());
                let by_path: std::collections::HashMap<String, FileInfo> =
                    fs.iter().map(|f| (f.path.clone(), f.clone())).collect();
                let allow = |f: &FileInfo| path_passes(f, filters);
                match recorder::stage("dense", || {
                    d.search(view, query, *space, FUSED_MAX, &by_path, &allow)
                }) {
                    Ok(h) => h,
                    Err(e) => {
                        let n = format!("dense retrieval did not run: {e}");
                        if !notes.contains(&n) {
                            notes.push(n);
                        }
                        Vec::new()
                    }
                }
            }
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
    Ok(Ran {
        lists,
        timed_out,
        notes,
        expansion: expanded,
    })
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
    fuse_weighted(lists, 1.0)
}

/// [`fuse`], with the `symbol` path's ranks weighted by `symbol_weight` (BP-33: a symbol the query
/// names exactly was drowned by ranked paths that agree on weaker files).
fn fuse_weighted(lists: Vec<(&'static str, Vec<Hit>)>, symbol_weight: f64) -> Vec<Hit> {
    let non_empty: Vec<_> = lists.into_iter().filter(|(_, h)| !h.is_empty()).collect();
    if non_empty.len() <= 1 {
        return non_empty.into_iter().next().map(|(_, h)| h).unwrap_or_default();
    }
    let mut fused: Vec<(Hit, f64, Vec<&'static str>)> = Vec::new();
    for (name, hits) in non_empty {
        for (rank, h) in hits.into_iter().enumerate() {
            let w = if name == "symbol" { symbol_weight } else { 1.0 };
            let s = w / (60.0 + rank as f64 + 1.0);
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

/// Seeds and additions of the graph expansion.
const EXPAND_SEEDS: usize = 10;
const EXPAND_MAX: usize = 10;

/// One hop along `Defines`, `Calls` (with `Instantiates`, a call to a constructor) and `Tests` edges
/// (resolved or better) from the files of the top
/// fused candidates, to files not already among the candidates and allowed by the call's filters. An
/// added file scores half its best seed's score (RET-043).
fn graph_expand(view: &View<'_>, hits: &mut Vec<Hit>, filters: &Filters) -> usize {
    use cerag_link::{EdgeKind, Tier};
    let Ok(Some(t)) = view.graph() else { return 0 };
    let files: std::collections::HashMap<String, FileInfo> = view
        .files()
        .unwrap_or_default()
        .into_iter()
        .map(|f| (f.path.clone(), f))
        .collect();
    let seeds: Vec<(String, f64)> = hits
        .iter()
        .take(EXPAND_SEEDS)
        .map(|h| (h.path.clone(), h.score))
        .collect();
    let mut seed_nodes: std::collections::HashMap<&str, Vec<u32>> = std::collections::HashMap::new();
    for n in 0..t.len() as u32 {
        let p = t.node_path(n);
        if let Some((sp, _)) = seeds.iter().find(|(sp, _)| sp == p) {
            seed_nodes.entry(sp.as_str()).or_default().push(n);
        }
    }
    let present: std::collections::HashSet<&str> = hits.iter().map(|h| h.path.as_str()).collect();
    let mut found: std::collections::BTreeMap<String, (f64, String)> = std::collections::BTreeMap::new();
    for (sp, score) in &seeds {
        for &n in seed_nodes.get(sp.as_str()).into_iter().flatten() {
            for e in t.out_edges(n).chain(t.in_edges(n)) {
                if !matches!(
                    e.kind,
                    EdgeKind::Defines | EdgeKind::Calls | EdgeKind::Instantiates | EdgeKind::Tests
                ) || e.tier < Tier::Resolved
                {
                    continue;
                }
                let other = if e.src == n { e.dst } else { e.src };
                let p = t.node_path(other);
                if p == sp || present.contains(p) || !files.get(p).is_some_and(|f| path_passes(f, filters)) {
                    continue;
                }
                let s = score * 0.5;
                let entry = found.entry(p.to_string()).or_insert((0.0, String::new()));
                if s > entry.0 {
                    *entry = (s, format!("graph: {:?} edge from {sp}", e.kind).to_lowercase());
                }
            }
        }
    }
    let mut add: Vec<(String, (f64, String))> = found.into_iter().collect();
    add.sort_by(|a, b| b.1.0.total_cmp(&a.1.0).then_with(|| a.0.cmp(&b.0)));
    add.truncate(EXPAND_MAX);
    let n = add.len();
    for (path, (score, reason)) in add {
        let f = &files[&path];
        hits.push(Hit {
            path,
            blob: String::new(),
            language: f.language.clone(),
            tier: 1,
            classes: f.classes,
            start_line: 0,
            end_line: 0,
            match_lines: Vec::new(),
            score,
            reason,
            symbol: None,
            also_in: Vec::new(),
        });
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
    n
}

/// Candidates reranked, and kept first after reranking (RET-042).
const RERANK_IN: usize = 100;
const RERANK_OUT: usize = 20;

/// Reranks the top candidates by their situating header and text (RET-042), through the gateway.
fn rerank(
    engine: &Engine,
    model: &dyn cerag_models::Reranker,
    view: &View<'_>,
    repo: &str,
    query: &str,
    hits: &mut Vec<Hit>,
) -> Result<(), String> {
    let n = hits.len().min(RERANK_IN);
    let docs = rerank_docs(view, &hits[..n]);
    let caller = search_caller(repo);
    let scores = engine
        .gateway
        .rerank(model, &caller, query, &docs)
        .map_err(|e| e.to_string())?;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
    let top: Vec<usize> = order.into_iter().take(RERANK_OUT).collect();
    recorder::decide("rerank", || {
        json!({
            "in": n, "out": top.len(),
            "order": top.iter().map(|i| json!({"was": i + 1, "path": hits[*i].path, "score": scores[*i]})).collect::<Vec<_>>(),
        })
    });
    let mut reordered: Vec<Hit> = top.iter().map(|i| hits[*i].clone()).collect();
    for (i, h) in hits.iter().enumerate() {
        if !top.contains(&i) {
            reordered.push(h.clone());
        }
    }
    for (rank, h) in reordered.iter_mut().take(top.len()).enumerate() {
        h.reason = format!("{} · reranked #{}", h.reason, rank + 1);
    }
    *hits = reordered;
    Ok(())
}

/// The text a reranker sees for each hit: its path, language and lines.
fn rerank_docs(view: &View<'_>, hits: &[Hit]) -> Vec<String> {
    hits.iter()
        .map(|h| {
            let body = if h.start_line > 0 {
                match view.render(&h.path, Some((h.start_line as usize, h.end_line as usize))) {
                    Ok(cerag_catalog::Rendered::Text(t)) => t,
                    _ => String::new(),
                }
            } else {
                String::new()
            };
            format!(
                "path: {}\nlanguage: {}\n\n{body}",
                h.path,
                h.language.as_deref().unwrap_or("unknown")
            )
        })
        .collect()
}

fn search_caller(repo: &str) -> cerag_models::gateway::Caller {
    cerag_models::gateway::Caller {
        tenant: "local".into(),
        repo: repo.to_string(),
        task_class: Some("search".into()),
        task_id: None,
    }
}

/// Reasoning-aware listwise reranking (RET-065, BP-56): the top candidates, within the budget, put in
/// the order a chat model reasons out. The rest keep their order below them.
fn reason_rerank(
    engine: &Engine,
    chat: &dyn cerag_models::ChatProvider,
    view: &View<'_>,
    repo: &str,
    query: &str,
    hits: &mut Vec<Hit>,
) -> Result<(), String> {
    let budget = cerag_models::reasoning::Budget::default();
    let n = hits.len().min(budget.max_candidates);
    let docs = rerank_docs(view, &hits[..n]);
    let scores =
        cerag_models::reasoning::listwise(&engine.gateway, chat, &search_caller(repo), query, &docs, &budget)
            .map_err(|e| e.to_string())?;
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|a, b| scores[*b].total_cmp(&scores[*a]).then(a.cmp(b)));
    recorder::decide("reason_rerank", || {
        json!({
            "in": n, "model": chat.info().key(),
            "order": order.iter().map(|i| json!({"was": i + 1, "path": hits[*i].path})).collect::<Vec<_>>(),
        })
    });
    let mut reordered: Vec<Hit> = order.iter().map(|i| hits[*i].clone()).collect();
    for (rank, h) in reordered.iter_mut().enumerate() {
        h.reason = format!("{} · reasoned #{}", h.reason, rank + 1);
    }
    reordered.extend(hits.drain(n..));
    *hits = reordered;
    Ok(())
}

/// Query decomposition and hypothetical code (RET-068, BP-56): extra ranked paths for a Change or Issue
/// query, from a chat model. Their lists are fused with the route's own.
fn model_paths(engine: &Engine, repo: &str, query: &str, plan: &mut router::Plan, notes: &mut Vec<String>) {
    let Some(chat) = engine.reasoner.as_deref() else {
        return;
    };
    if !matches!(plan.class, QueryClass::Change | QueryClass::Issue) {
        return;
    }
    let caller = search_caller(repo);
    if engine.layers.decompose {
        match recorder::stage("decompose", || {
            cerag_models::reasoning::decompose(&engine.gateway, chat, &caller, query)
        }) {
            Ok(subs) => {
                recorder::decide("decomposition", || json!({ "queries": subs }));
                plan.paths.extend(subs.into_iter().map(router::Path::Ranked));
            }
            Err(e) => notes.push(format!("query decomposition did not run: {e}")),
        }
    }
    if engine.layers.hypothetical {
        match recorder::stage("hypothetical", || {
            cerag_models::reasoning::hypothetical(&engine.gateway, chat, &caller, query)
        }) {
            Ok(code) if !code.is_empty() => {
                recorder::decide("hypothetical", || json!({ "chars": code.len() }));
                plan.paths.push(router::Path::Salient(code));
            }
            Ok(_) => {}
            Err(e) => notes.push(format!("hypothetical code did not run: {e}")),
        }
    }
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
    // A range is cited only within the file's lines: a file with none is cited whole (BP-33's shadow
    // replay found `py.typed:1` cited for an empty file, which fails validation).
    let mut h = std::borrow::Cow::Borrowed(h);
    if h.start_line > 0
        && let Ok(Some(total)) = view.line_count(&h.path)
        && h.end_line > total
    {
        let c = h.to_mut();
        if total == 0 {
            (c.start_line, c.end_line) = (0, 0);
        } else {
            c.end_line = total;
            c.start_line = c.start_line.min(total);
        }
        c.match_lines.retain(|l| *l <= total);
    }
    let h = h.as_ref();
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
                globs.extend(path_globs(g));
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
    let mut plan = if overridden {
        explicit(&a.mode, &query)
    } else {
        router::route_with(&query, engine.layers.issue_route)
    };
    // With the dense layer off (an ablation, RET-040), the route has no dense paths; a mode that only
    // has dense paths (`semantic`) keeps them and says why they did not run.
    let issue_lexical = plan.class == QueryClass::Issue && !engine.layers.issue_models;
    if (!engine.layers.dense || issue_lexical) && plan.paths.iter().any(|p| !p.uses_model()) {
        plan.paths.retain(|p| !p.uses_model());
    }
    if !overridden {
        model_paths(engine, &r.scope.repo, &query, &mut plan, &mut notes);
    }
    // Generated retrieval fields (BP-53): on Concept and Change routes, when their layer is on and the
    // repository has a generated layer. A field is a ranking signal only: results show code.
    let derived = engine
        .derived
        .get(&r.scope.repo)
        // Generated text summarises the whole repository: never for a caller held to path rules.
        .filter(|_| r.view.gate().is_none())
        .filter(|_| matches!(plan.class, QueryClass::Concept | QueryClass::Change))
        .filter(|_| !overridden || matches!(a.mode.as_str(), "hybrid" | "semantic"));
    let fields: Vec<&'static str> = derived
        .map(|_| {
            [
                (engine.layers.descriptions, "described"),
                (engine.layers.summaries, "summarised"),
            ]
            .into_iter()
            .filter_map(|(on, name)| on.then_some(name))
            .collect()
        })
        .unwrap_or_default();
    let mut route_paths: Vec<String> = fields.iter().map(|f| f.to_string()).collect();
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
    // Dense paths exist only on Concept and Change routes (TOOL-051).
    debug_assert!(
        !plan.paths.iter().any(|p| p.uses_model())
            || matches!(
                plan.class,
                QueryClass::Concept | QueryClass::Change | QueryClass::Issue
            )
    );
    let dense = crate::dense::Dense {
        cache: &engine.dense,
        gateway: &engine.gateway,
        models: &engine.embedders,
        backend: engine.dense_backend,
        repo: &r.scope.repo,
    };
    let mut ran = recorder::stage("fetch", || {
        run_plan(
            &r.view,
            &plan,
            &filters,
            a.ignore_case,
            engine.layers.dense.then_some(&dense),
        )
    })?;
    if let Some(d) = derived {
        for field in &fields {
            let index = if *field == "described" {
                &d.descriptions
            } else {
                &d.summaries
            };
            let hits = recorder::stage("derived", || {
                generated_hits(&r.view, index, &query, &filters, field)
            });
            ran.lists.push((field, hits));
        }
    }
    if ran.timed_out {
        notes.push("the search hit its time limit; results are partial".into());
    }
    notes.append(&mut ran.notes);
    if !ran.expansion.is_empty() {
        recorder::decide("expansion", || json!({ "terms": ran.expansion }));
    }
    if matches!(plan.class, QueryClass::Change) {
        notes.push("a change or architecture question: `graph`, `impact`, `repo_map` and `history` give structure and past changes".into());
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
    let mut hits = recorder::stage("fuse", || fuse_weighted(ran.lists, engine.layers.symbol_weight));
    // Graph-aware expansion (RET-043): ablation-gated, off unless the gate turned it on.
    if engine.layers.graph_expansion && matches!(plan.class, QueryClass::Concept | QueryClass::Change) {
        let added = recorder::stage("graph_expand", || graph_expand(&r.view, &mut hits, &filters));
        if added > 0 {
            recorder::decide("graph_expansion", || json!({ "added": added }));
        }
    }
    // Reranking (RET-042): the top 100 fused candidates of Concept, Change and Issue routes, 20 kept
    // first. Never for Path, Identifier, Literal or Regex routes.
    let trained = engine
        .trace_ranker
        .as_ref()
        .filter(|model| ctx.scope == cerag_authz::ReadScope::All && model.allows("local", &r.scope.repo));
    let reranker = trained
        .map(|rr| rr as &dyn cerag_models::Reranker)
        .or(engine.reranker.as_deref());
    if let Some(rr) = reranker
        && (matches!(plan.class, QueryClass::Concept | QueryClass::Change)
            || (plan.class == QueryClass::Issue && engine.layers.issue_models))
        && hits.len() > 1
    {
        match recorder::stage("rerank", || {
            // A long issue is cut to its head: rerankers bound the query with each document.
            rerank(
                engine,
                rr,
                &r.view,
                &r.scope.repo,
                router::head(&query, 2_000),
                &mut hits,
            )
        }) {
            Ok(()) => {}
            Err(e) => notes.push(format!("reranking did not run: {e}")),
        }
    }
    // Reasoning-aware reranking (RET-065, BP-56): ablation-gated, off by default.
    let reason = match engine.layers.reasoning_rerank {
        crate::engine::Trigger::Off => false,
        crate::engine::Trigger::Always => true,
        crate::engine::Trigger::Auto => {
            matches!(plan.class, QueryClass::Change | QueryClass::Issue) || router::is_multi_hop(&query)
        }
    };
    if let Some(chat) = engine.reasoner.as_deref()
        && reason
        && matches!(
            plan.class,
            QueryClass::Concept | QueryClass::Change | QueryClass::Issue
        )
        && hits.len() > 1
        && let Err(e) = recorder::stage("reason_rerank", || {
            reason_rerank(engine, chat, &r.view, &r.scope.repo, &query, &mut hits)
        })
    {
        notes.push(format!("reasoning rerank did not run: {e}"));
    }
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
                &fuse(run_plan(&r.view, &plan, &open, a.ignore_case, None)?.lists),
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
            near = near_items(
                &r.view,
                &fuse(run_plan(&r.view, &plan, &filters, true, None)?.lists),
            )?;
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
                &fuse(run_plan(&r.view, &ranked, &filters, a.ignore_case, None)?.lists),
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

/// A path argument with `./`, a trailing `/` and surrounding space removed; `.` is the root (``).
pub(crate) fn normalise_path_arg(p: &str) -> String {
    let p = p.trim();
    let p = p.strip_prefix("./").unwrap_or(p);
    let p = p.trim_matches('/');
    if p == "." { String::new() } else { p.to_string() }
}

/// The globs a `paths` entry stands for. A pattern with wildcards is used as written; a plain path
/// matches itself and everything under it, so `tests` and `tests/` filter to the `tests` directory as an
/// agent expects (BP-58: plain directory names matched nothing, in 72 live searches).
pub(crate) fn path_globs(p: &str) -> Vec<String> {
    if p.contains(['*', '?', '[', '{']) {
        return vec![p.trim().to_string()];
    }
    let p = normalise_path_arg(p);
    if p.is_empty() {
        return vec!["**".into()];
    }
    vec![format!("{p}/**"), p]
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
    fn plain_paths_filter_to_the_directory_and_globs_stay_as_written() {
        assert_eq!(path_globs("tests"), vec!["tests/**", "tests"]);
        assert_eq!(path_globs("./testing/"), vec!["testing/**", "testing"]);
        assert_eq!(path_globs("src/a.py"), vec!["src/a.py/**", "src/a.py"]);
        assert_eq!(path_globs("."), vec!["**"]);
        assert_eq!(path_globs("tests/**/*.py"), vec!["tests/**/*.py"]);
        assert_eq!(normalise_path_arg("./src/"), "src");
        assert_eq!(normalise_path_arg("."), "");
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
