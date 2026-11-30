//! `tests`: the tests that exercise a symbol or file, ranked, with why and how to run them (GRA-050,
//! BP-16).
//!
//! Signals, strongest first: the test calls, constructs or references the target (`resolved`, or
//! `candidate` for a name match), the test file imports it, or the test's name follows a convention for
//! it (`inferred`). With `depth` above 1, tests of the target's callers count too, at half the weight
//! per step.

use super::graph_common::{self, node_id};
use super::parse;
use crate::common::{Common, Finish, Page, finish, overhead, resume};
use crate::engine::{CallContext, Engine};
use crate::envelope::{Data, Envelope, TestHistory, TestOutcome, ToolError};
use crate::schema::{boolean, common, integer, object, string};
use crate::text::visible;
use crate::view::View;
use cerag_link::model::Rule;
use cerag_link::traverse::{self, Direction, Limits};
use cerag_link::{EdgeKind, LinkTable, NodeKind, Tier};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

pub(super) fn def() -> super::ToolDef {
    let mut props = vec![
        ("symbol", string("Symbol id (path#Name) or file path.")),
        ("name", string("Symbol name, when there is no id.")),
        (
            "depth",
            integer("1: direct tests; more adds tests of callers.", 1, 3, 1),
        ),
        ("limit", integer("Tests.", 1, 100, 20)),
        ("project", string("Only tests in this project (name or root).")),
    ];
    props.push((
        "include_history",
        boolean("Include recent CI results and same-input flakiness."),
    ));
    props.push((
        "history_window",
        integer("Recent outcomes per test for flakiness.", 1, 100, 20),
    ));
    props.extend(common(true));
    super::ToolDef {
        name: "tests",
        title: "Find tests for code",
        description: "Lists the tests that exercise a symbol or file, ranked, with the signals behind each (calls, imports, naming) and a command to run it. Use it before or after changing code to know which tests to run or update; impact covers everything a change affects. Example: {\"symbol\": \"src/store.py#Store.save\"}",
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
    #[serde(default = "one")]
    depth: u32,
    #[serde(default = "twenty")]
    limit: usize,
    #[serde(default)]
    project: Option<String>,
    #[serde(default)]
    include_history: bool,
    history_window: Option<usize>,
    #[serde(default)]
    cursor: Option<String>,
    #[serde(flatten)]
    common: Common,
}

fn one() -> u32 {
    1
}

fn twenty() -> usize {
    20
}

/// A test found for a target.
#[derive(Debug, Clone)]
pub(super) struct Hit {
    /// The test case node (a file node for file-level frameworks and import or naming signals).
    pub node: u32,
    /// Combined score in 0..1.
    pub score: f64,
    /// Signals with their weights.
    pub signals: Vec<(f64, String)>,
}

fn weight(rule: Rule, tier: Tier, to_file: bool) -> (f64, &'static str) {
    match (rule, tier) {
        (Rule::Coverage, _) => (0.75, "reported coverage"),
        (Rule::TestCall, Tier::Resolved | Tier::Exact) => (1.0, "calls it (resolved)"),
        (Rule::TestCall, _) => (0.6, "calls it (candidate: name match)"),
        (Rule::TestImport, _) if to_file => (0.3, "its file imports this file"),
        (Rule::TestImport, _) => (0.45, "its file imports it"),
        (Rule::TestNaming, _) if to_file => (0.3, "named after this file"),
        (Rule::TestNaming, _) => (0.35, "named after it"),
        _ => (0.2, "linked to it"),
    }
}

/// Tests reaching `targets`, each a node with a weight and a description of how it relates to the
/// asked target (empty for the target itself).
pub(super) fn find(t: &LinkTable, targets: &[(u32, f64, String)]) -> Vec<Hit> {
    let mut hits: HashMap<u32, Hit> = HashMap::new();
    for (n, w, how) in targets {
        let to_file = t.node_kind(*n) == NodeKind::File;
        for e in t
            .in_edges(*n)
            .filter(|e| e.kind == EdgeKind::Tests || (e.kind == EdgeKind::Covers && (!to_file || *w == 1.0)))
        {
            let (sw, mut what) = weight(e.rule, e.tier, to_file);
            if e.kind == EdgeKind::Covers && t.node_kind(e.src) == NodeKind::File {
                what = "reported file-level coverage";
            }
            let s = w * sw;
            let label = if how.is_empty() {
                what.to_string()
            } else {
                format!("{what}: {how}")
            };
            let h = hits.entry(e.src).or_insert(Hit {
                node: e.src,
                score: 0.0,
                signals: Vec::new(),
            });
            if !h.signals.iter().any(|(_, l)| *l == label) {
                h.signals.push((s, label));
            }
        }
    }
    let mut out: Vec<Hit> = hits
        .into_values()
        .map(|mut h| {
            h.signals.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            h.signals.truncate(4);
            // Independent signals: 1 - Π(1 - s).
            h.score = 1.0 - h.signals.iter().fold(1.0, |acc, (s, _)| acc * (1.0 - s.min(1.0)));
            h
        })
        .collect();
    out.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then(t.node_path(a.node).cmp(t.node_path(b.node)))
            .then(t.nodes.line[a.node as usize].cmp(&t.nodes.line[b.node as usize]))
    });
    out
}

/// The targets of a call: the nodes themselves; for a file, its symbols too; for a type, its members;
/// and each symbol's file at a lower weight (imports and naming point at files).
pub(super) fn expand(t: &LinkTable, starts: &[u32]) -> Vec<(u32, f64, String)> {
    let mut out: Vec<(u32, f64, String)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut add = |out: &mut Vec<(u32, f64, String)>, n: u32, w: f64, how: String| {
        if seen.insert(n) {
            out.push((n, w, how));
        }
    };
    for &s in starts {
        add(&mut out, s, 1.0, String::new());
        let file_of = t.nodes.file[s as usize];
        match t.node_kind(s) {
            NodeKind::File => {
                for n in t.files.len() as u32..t.len() as u32 {
                    if t.nodes.file[n as usize] == file_of {
                        add(&mut out, n, 0.9, String::new());
                    }
                }
            }
            NodeKind::Symbol(_) => {
                for e in t.out_edges(s).filter(|e| e.kind == EdgeKind::Contains) {
                    add(&mut out, e.dst, 0.9, String::new());
                }
                add(&mut out, file_of, 0.8, String::new());
            }
        }
    }
    out
}

fn module_path(path: &str) -> String {
    path.trim_end_matches(".py").replace('/', ".")
}

/// A command that runs one test, by framework.
pub(super) fn run_command(view: &View<'_>, t: &LinkTable, n: u32, framework: &str) -> Option<String> {
    let path = t.node_path(n);
    let file_level = t.node_kind(n) == NodeKind::File;
    let q = &t.nodes.qualified[n as usize];
    let name = &t.nodes.name[n as usize];
    let dir = path.rfind('/').map(|i| &path[..i]).unwrap_or(".");
    let has = |p: &str| view.file(p).ok().flatten().is_some();
    let quote = |s: &str| -> Option<String> {
        s.chars()
            .all(|c| c.is_alphanumeric() || "_./:#-$".contains(c))
            .then(|| s.to_string())
    };
    Some(match framework {
        "pytest" if file_level => format!("pytest {}", quote(path)?),
        "pytest" => format!("pytest {}::{}", quote(path)?, quote(&q.replace('.', "::"))?),
        "unittest" if file_level => format!("python -m unittest {}", quote(&module_path(path))?),
        "unittest" => format!("python -m unittest {}.{}", quote(&module_path(path))?, quote(q)?),
        "go" if name.starts_with("Benchmark") => {
            format!("go test ./{} -run '^$' -bench '^{}$'", quote(dir)?, quote(name)?)
        }
        "go" if file_level => format!("go test ./{}", quote(dir)?),
        "go" => format!("go test ./{} -run '^{}$'", quote(dir)?, quote(name)?),
        "cargo" => {
            let target = path
                .strip_prefix("tests/")
                .filter(|p| !p.contains('/'))
                .map(|p| format!(" --test {}", p.trim_end_matches(".rs")))
                .unwrap_or_default();
            if file_level {
                format!("cargo test{target}")
            } else {
                format!("cargo test{target} {}", quote(&q.replace('.', "::"))?)
            }
        }
        "junit" => {
            let class = path.rsplit('/').next()?.split('.').next()?;
            let method = (!file_level).then_some(name.as_str());
            if has("build.gradle") || has("build.gradle.kts") || has("settings.gradle.kts") {
                let m = method.map(|m| format!(".{m}")).unwrap_or_default();
                format!("gradle test --tests '*{}{}'", quote(class)?, quote(&m)?)
            } else {
                let m = method.map(|m| format!("#{m}")).unwrap_or_default();
                format!("mvn test -Dtest={}{}", quote(class)?, quote(&m)?)
            }
        }
        "xunit" | "nunit" | "mstest" if file_level => return None,
        "xunit" | "nunit" | "mstest" => format!("dotnet test --filter FullyQualifiedName~{}", quote(q)?),
        "jest" => format!("npx jest {}", quote(path)?),
        "vitest" => format!("npx vitest run {}", quote(path)?),
        _ => return None,
    })
}

pub(super) fn test_item(view: &View<'_>, t: &LinkTable, h: &Hit) -> crate::envelope::Item {
    let n = h.node;
    let path = t.node_path(n).to_string();
    let line = if t.node_kind(n) == NodeKind::File {
        0
    } else {
        t.nodes.line[n as usize]
    };
    let fw = t
        .tests
        .framework(t.nodes.file[n as usize])
        .unwrap_or("")
        .to_string();
    let classes = view.file(&path).ok().flatten().map(|f| f.classes).unwrap_or(0);
    let mut it = crate::common::item(
        view,
        &path,
        classes,
        Data::Test {
            id: node_id(t, n),
            name: visible(&t.nodes.name[n as usize]),
            path: visible(&path),
            line,
            framework: fw.clone(),
            signals: h.signals.iter().map(|(_, s)| visible(s)).collect(),
            run: run_command(view, t, n, &fw).map(|r| visible(&r)),
            history: None,
        },
        line,
        line,
        Some((h.score * 100.0).round() / 100.0),
        None,
    );
    if t.node_kind(n) != NodeKind::File {
        it.id = Some(node_id(t, n));
    }
    it.project = graph_common::project_name(t, n);
    it
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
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
    let mut notes = Vec::new();
    let mut targets = expand(&t, &starts);
    if a.depth > 1 {
        let symbols: Vec<u32> = targets
            .iter()
            .map(|x| x.0)
            .filter(|&n| t.node_kind(n) != NodeKind::File)
            .collect();
        let tr = traverse::bfs(
            &t,
            &symbols,
            &[EdgeKind::Calls, EdgeKind::Instantiates, EdgeKind::References],
            Direction::In,
            Limits {
                depth: a.depth - 1,
                nodes: 2_000,
                time: Duration::from_millis(300),
                min_tier: Tier::Candidate,
                ..Limits::default()
            },
        );
        for x in tr.reached {
            if t.tests.is_test_file(t.nodes.file[x.node as usize]) {
                continue;
            }
            let w = 0.5f64.powi(x.depth as i32) * if x.tier >= Tier::Resolved { 1.0 } else { 0.6 };
            let how = format!("through {} at depth {}", node_id(&t, x.node), x.depth);
            targets.push((x.node, w, how));
        }
        if tr.truncated.is_some() {
            notes.push("the caller search stopped early; lower `depth`".into());
        }
    }
    let scope = match graph_common::project_scope(&t, a.project.as_deref()) {
        Ok(s) => s,
        Err(e) => return Err(e.with_scope(r.scope)),
    };
    let mut hits = find(&t, &targets);
    if hits
        .iter()
        .any(|h| h.signals.iter().any(|(_, s)| s.starts_with("reported ")))
    {
        notes.push(graph_common::COVERAGE_NOTE.into());
    }
    if let Some(ps) = &scope {
        hits.retain(|h| graph_common::node_project(&t, h.node).is_some_and(|p| ps.contains(&p)));
    } else {
        notes.extend(graph_common::crossing_note(
            &t,
            &starts,
            hits.iter().map(|h| h.node),
        ));
    }
    if starts
        .iter()
        .all(|&s| t.tests.is_test_file(t.nodes.file[s as usize]))
    {
        notes.push("the target is test code itself".into());
    }
    if hits.is_empty() {
        notes.push(if t.tests.cases.is_empty() {
            "the index found no tests in this repository".into()
        } else {
            "no test reaches the target; try depth 2 or 3 for tests of its callers".into()
        });
    }
    let offset = resume(engine, "tests", raw, a.cursor.as_deref(), &r.view.generation_id())?;
    let total = hits.len() as u64;
    let (cap, cap_note) = a.common.cap();
    notes.extend(cap_note);
    let mut page = Page::new(cap, a.limit, overhead(&r.scope, &r.notes, ctx), ctx.family);
    for h in hits.iter().skip(offset as usize) {
        let mut item = test_item(&r.view, &t, h);
        if a.include_history && t.node_kind(h.node) != NodeKind::File {
            let n = h.node as usize;
            let path = t.node_path(h.node);
            let stem = path.rsplit_once('.').map_or(path, |(stem, _)| stem);
            let module = stem.replace('/', ".");
            let class = t.nodes.qualified[n]
                .rsplit_once('.')
                .map_or(module.clone(), |(owner, _)| format!("{module}.{owner}"));
            let history = engine
                .index
                .catalog
                .ci_test_history(
                    &r.scope.repo,
                    path,
                    &class,
                    &t.nodes.name[n],
                    a.history_window.unwrap_or(cerag_catalog::ci::HISTORY_WINDOW),
                )
                .map_err(ToolError::internal)?;
            if !history.results.is_empty()
                && let Data::Test { history: slot, .. } = &mut item.data
            {
                *slot = Some(TestHistory {
                    passes: history.passes,
                    failures: history.failures,
                    flakiness: history.flakiness,
                    results: history
                        .results
                        .into_iter()
                        .take(5)
                        .map(|r| {
                            let status = r.status.name();
                            let suspected_injection = crate::text::ci_injection([
                                r.commit.as_str(),
                                r.run.as_str(),
                                r.job.as_str(),
                                status,
                            ]);
                            TestOutcome {
                                commit: r.commit,
                                run: r.run,
                                job: r.job,
                                status: status.into(),
                                duration_ms: r.duration_ms,
                                suspected_injection,
                            }
                        })
                        .collect(),
                });
                item.trust = cerag_core::trust::TrustClass::External;
            }
        }
        if !page.push(item) {
            break;
        }
    }
    Ok(finish(
        engine,
        ctx,
        r,
        page,
        Finish::items("tests", raw, offset, total).notes(notes),
    ))
}
