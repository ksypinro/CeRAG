//! `context_pack`: budgeted, cited context for a task (BP-19, TOOL-020, Section 12).
//!
//! The assembler is `cerag-context`; this module resolves the scope and the seeds, adapts the view to
//! the assembler's [`cerag_context::Source`], and returns the pack as labelled items with a header. The
//! text rendering of the result is the pack itself, in the requested format.

use super::graph_common;
use super::parse;
use crate::common::{Common, trust_for};
use crate::engine::{CallContext, Engine};
use crate::envelope::{
    ContextItem, Data, Elided, Envelope, ErrorCode, Item, PackCandidate, PackHeader, ToolError,
};
use crate::schema::{boolean, enumeration, integer, object, string, strings};
use crate::text::visible;
use crate::tokens::{self, ModelFamily};
use crate::view::View;
use cerag_context::{FileMeta, Format, Request, Rules, Seed, SeedTarget, Source, TaskClass, Tokenizer};
use cerag_facts::FactSegment;
use cerag_link::LinkTable;
use serde::Deserialize;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Largest budget per pack.
pub const MAX_BUDGET: u64 = 64_000;

pub(super) fn def() -> super::ToolDef {
    let props = vec![
        ("task", string("What the context is for.")),
        (
            "task_class",
            enumeration(
                "T1 find, T2 explain, T3 impact, T4 review, T5 debug, T6 change.",
                &["T1", "T2", "T3", "T4", "T5", "T6"],
                "T2",
            ),
        ),
        (
            "seeds",
            strings("Symbol ids, paths, citations, key:NAME or diff:REV.", None),
        ),
        ("focus", strings("Files already in view.", None)),
        ("budget_tokens", integer("Pack size.", 500, MAX_BUDGET, 8_000)),
        (
            "format",
            enumeration("Rendering.", &["markdown", "tagged", "json"], "markdown"),
        ),
        (
            "model_family",
            enumeration("Tokenizer.", &["generic", "claude", "gpt", "gemini"], "generic"),
        ),
        (
            "context_window",
            integer("Model window, for the ceiling.", 8_000, 2_000_000, 128_000),
        ),
        (
            "native",
            enumeration(
                "Also emit the pack as native citable content.",
                &["anthropic"],
                "anthropic",
            ),
        ),
        ("snapshot", string("snapshot of the previous pack.")),
        ("state", super::state_pack::schema()),
        ("manifest", boolean("Include every candidate.")),
        ("repo", json!({ "type": "string" })),
        ("ref", json!({ "type": "string" })),
        ("require_fresh", json!({ "type": "boolean" })),
    ];
    super::ToolDef {
        name: "context_pack",
        title: "Assemble context for a task",
        description: "Builds the smallest cited set of code a task needs, within a token budget: seeds (or search matches for the task), what they call and are called by, types, tests, configuration, docs. Use it to start a task; pass `snapshot` back on later calls. With `state` (claims with citations, decisions, questions, files touched) it instead compacts a long session to cited state, rechecking each citation. Example: {\"task\": \"how are retries configured?\", \"seeds\": [\"src/net.rs#retry\"]}",
        input: object(props, &[]),
        core: false,
    }
}

#[derive(Deserialize)]
struct Args {
    #[serde(default)]
    task: String,
    #[serde(default)]
    task_class: Option<String>,
    #[serde(default)]
    seeds: Vec<String>,
    #[serde(default)]
    focus: Vec<String>,
    #[serde(default = "eight_k")]
    budget_tokens: u64,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    model_family: Option<ModelFamily>,
    #[serde(default)]
    context_window: Option<u64>,
    #[serde(default)]
    snapshot: Option<String>,
    #[serde(default)]
    manifest: bool,
    #[serde(default)]
    native: Option<String>,
    /// Compaction to cited state (CTX-071): handled by `state_pack`.
    #[serde(default)]
    #[allow(dead_code)]
    state: Option<Value>,
    #[serde(flatten)]
    common: Common,
}

fn eight_k() -> u64 {
    8_000
}

/// The tokenizer for a model family: the per-family estimate, or for no family the conservative
/// estimator with its margin (CTX-040).
pub enum FamilyTokenizer {
    /// A declared family.
    Family(ModelFamily),
    /// Nothing declared.
    Conservative(cerag_context::tokens::Conservative),
}

impl FamilyTokenizer {
    /// The tokenizer for `family`.
    pub fn new(family: ModelFamily) -> Self {
        match family {
            ModelFamily::Generic => FamilyTokenizer::Conservative(Default::default()),
            f => FamilyTokenizer::Family(f),
        }
    }
}

impl Tokenizer for FamilyTokenizer {
    fn count(&self, text: &str) -> u64 {
        match self {
            FamilyTokenizer::Family(f) => tokens::estimate(text, *f),
            FamilyTokenizer::Conservative(c) => c.count(text),
        }
    }

    fn name(&self) -> String {
        match self {
            FamilyTokenizer::Family(f) => format!("{}-estimate", f.name()),
            FamilyTokenizer::Conservative(c) => c.name(),
        }
    }
}

/// Advertised windows per family, for the default ceiling when the caller gives none.
fn default_window(f: ModelFamily) -> u64 {
    match f {
        ModelFamily::Claude => 200_000,
        ModelFamily::Gemini => 1_000_000,
        ModelFamily::Gpt | ModelFamily::Generic => 128_000,
    }
}

/// The expansion rules: the engine's, else `CERAG_CONTEXT_RULES`, else the compiled-in file.
pub fn rules(engine: &Engine) -> Result<Arc<Rules>, ToolError> {
    if let Some(r) = &engine.context_rules {
        return Ok(r.clone());
    }
    static RULES: OnceLock<Result<Arc<Rules>, String>> = OnceLock::new();
    RULES
        .get_or_init(|| match std::env::var_os("CERAG_CONTEXT_RULES") {
            Some(p) => Rules::load(std::path::Path::new(&p))
                .map(Arc::new)
                .map_err(|e| e.to_string()),
            None => Ok(Arc::new(Rules::builtin())),
        })
        .clone()
        .map_err(|e| {
            ToolError::new(
                ErrorCode::Unavailable,
                format!("the context rules do not load: {e}"),
            )
        })
}

/// The view as the assembler's source, with file reads cached for the call.
struct ViewSource<'v, 'a> {
    view: &'v View<'a>,
    table: Arc<LinkTable>,
    repo: String,
    overlay: Option<String>,
    lines: RefCell<HashMap<String, Option<Arc<Vec<String>>>>>,
    facts: RefCell<HashMap<String, Option<Arc<FactSegment>>>>,
    meta: RefCell<HashMap<String, Option<FileMeta>>>,
}

impl Source for ViewSource<'_, '_> {
    fn table(&self) -> &LinkTable {
        &self.table
    }

    fn facts(&self, path: &str) -> Option<Arc<FactSegment>> {
        if let Some(f) = self.facts.borrow().get(path) {
            return f.clone();
        }
        let f = self.view.facts(path).ok().flatten().map(Arc::new);
        self.facts.borrow_mut().insert(path.to_string(), f.clone());
        f
    }

    fn lines(&self, path: &str) -> Option<Arc<Vec<String>>> {
        if let Some(l) = self.lines.borrow().get(path) {
            return l.clone();
        }
        let l = match self.view.render(path, None) {
            Ok(cerag_catalog::Rendered::Text(t)) => Some(Arc::new(t.lines().map(String::from).collect())),
            _ => None,
        };
        self.lines.borrow_mut().insert(path.to_string(), l.clone());
        l
    }

    fn meta(&self, path: &str) -> Option<FileMeta> {
        if let Some(m) = self.meta.borrow().get(path) {
            return m.clone();
        }
        let m = self.view.file(path).ok().flatten().map(|f| {
            use cerag_classify::class;
            FileMeta {
                blob: self.view.blob(path).ok().flatten().unwrap_or_default(),
                trust: trust_for(f.classes).code().to_string(),
                test: f.classes & class::TEST != 0,
                generated: f.classes & class::GENERATED != 0,
                vendored: f.classes & class::VENDORED != 0,
                language: f.language.clone(),
            }
        });
        self.meta.borrow_mut().insert(path.to_string(), m.clone());
        m
    }

    fn label(&self) -> String {
        self.view.cite_label()
    }

    fn generation(&self) -> String {
        self.view.generation_id()
    }

    fn overlay(&self) -> Option<String> {
        self.overlay.clone()
    }

    fn repo(&self) -> String {
        self.repo.clone()
    }

    fn visible(&self, s: &str) -> String {
        visible(s)
    }
}

/// A seed argument: `key:NAME`, a symbol id, a citation or a path.
fn seed(t: &LinkTable, s: &str) -> Result<SeedTarget, ToolError> {
    let s = s.trim();
    if let Some(k) = s.strip_prefix("key:") {
        return Ok(SeedTarget::Key(k.trim().to_string()));
    }
    if s.contains('#') {
        let nodes = graph_common::nodes(t, Some(s), None).map_err(|mut e| {
            e.parameter = Some("seeds".into());
            e
        })?;
        return Ok(SeedTarget::Node(nodes[0]));
    }
    let body = s.split('@').next().unwrap_or(s).trim_start_matches("./");
    if let Some((p, r)) = body.rsplit_once(':')
        && let Some(f) = t.find(&cerag_link::model::file_key(p))
    {
        let (a, b) = match r.split_once('-') {
            Some((a, b)) => (a.parse().ok(), b.parse().ok()),
            None => (r.parse().ok(), r.parse().ok()),
        };
        if let (Some(a), Some(b)) = (a, b)
            && a >= 1
            && b >= a
        {
            return Ok(SeedTarget::Lines {
                file: f,
                start: a,
                end: b,
            });
        }
    }
    match t.find(&cerag_link::model::file_key(body)) {
        Some(f) => Ok(SeedTarget::Node(f)),
        None => {
            let mut e = ToolError::new(
                ErrorCode::NotFound,
                format!(
                    "seed `{}` is not a symbol id, an indexed file, a citation or key:NAME",
                    visible(s)
                ),
            );
            e.parameter = Some("seeds".into());
            e.accepted = crate::common::closest(body, t.files.iter().map(String::as_str), 5)
                .into_iter()
                .map(visible)
                .collect();
            Err(e)
        }
    }
}

/// Most changed files a `diff:` seed parses.
const DIFF_FILES: usize = 60;

/// Seeds for `diff:REV`: the definitions that changed between `REV` and the snapshot (CTX-010), signature
/// changes first. Files that changed without a parsed definition change are seeds by themselves.
fn diff_seeds(view: &View<'_>, t: &LinkTable, rev: &str) -> Result<(Vec<Seed>, String), ToolError> {
    let repo = view
        .repo()
        .ok_or_else(|| ToolError::new(ErrorCode::Unavailable, "a diff seed needs a Git repository"))?;
    let base = repo.resolve(rev).map_err(|_| {
        let mut e = ToolError::new(
            ErrorCode::NotFound,
            format!("no commit `{}` for the diff seed", visible(rev)),
        );
        e.parameter = Some("seeds".into());
        e
    })?;
    let old: HashMap<String, String> = repo
        .ls_tree(&base)
        .map_err(ToolError::internal)?
        .into_iter()
        .map(|e| (e.path, e.oid))
        .collect();
    let now = view.blobs().map_err(ToolError::internal)?;
    let mut changed: Vec<(String, Option<String>, String)> = now
        .into_iter()
        .filter(|(p, b)| old.get(p) != Some(b))
        .map(|(p, b)| {
            let o = old.get(&p).cloned();
            (p, o, b)
        })
        .collect();
    let total = changed.len();
    changed.retain(|(p, _, _)| t.find(&cerag_link::model::file_key(p)).is_some());
    changed.truncate(DIFF_FILES);
    let mut seeds: Vec<Seed> = Vec::new();
    let mut symbols = 0;
    for (path, old_blob, new_blob) in &changed {
        let Some(f) = t.find(&cerag_link::model::file_key(path)) else {
            continue;
        };
        let new_facts = view.facts(path).ok().flatten();
        let new_bytes = repo.read_blob(new_blob, 8 << 20).ok();
        let old_side = old_blob.as_ref().and_then(|b| {
            let bytes = repo.read_blob(b, 8 << 20).ok()?;
            let facts = super::history::parse_blob(path, &bytes)?;
            Some((bytes, facts))
        });
        let mut any = false;
        if let (Some(nf), Some(nb)) = (&new_facts, &new_bytes) {
            let changes = cerag_history::syntax::diff(
                old_side.as_ref().map(|(b, f)| (b.as_slice(), f)),
                Some((nb.as_slice(), nf)),
            );
            for c in changes {
                let weight = match c.change {
                    cerag_history::Change::Signature => 1.0,
                    cerag_history::Change::Body
                    | cerag_history::Change::Renamed { .. }
                    | cerag_history::Change::Moved { .. } => 0.9,
                    cerag_history::Change::Added => 0.8,
                    cerag_history::Change::Formatting | cerag_history::Change::Removed => continue,
                };
                let node = (t.files.len() as u32..t.len() as u32).find(|&n| {
                    t.nodes.file[n as usize] == f
                        && t.nodes.qualified[n as usize] == c.qualified
                        && t.nodes.line[n as usize] == c.line
                });
                if let Some(n) = node
                    && !seeds.iter().any(|s| s.target == SeedTarget::Node(n))
                {
                    seeds.push(Seed {
                        target: SeedTarget::Node(n),
                        weight,
                        origin: format!("diff: {}", c.change.name()),
                    });
                    symbols += 1;
                    any = true;
                }
            }
        }
        if !any {
            seeds.push(Seed {
                target: SeedTarget::Node(f),
                weight: 0.6,
                origin: "diff: file".into(),
            });
        }
    }
    // Signature changes first: their callers are what a review must check.
    seeds.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    let note = format!(
        "the diff from {} changes {total} files; {} were read, {symbols} changed definitions are seeds",
        visible(rev),
        changed.len()
    );
    Ok((seeds, note))
}

/// Seeds from the router: `search` on the task text (CTX-002 stage 1).
fn routed(
    engine: &Engine,
    ctx: &CallContext,
    a: &Args,
    t: &LinkTable,
) -> Result<(Vec<Seed>, String), ToolError> {
    let query: String = a.task.chars().take(400).collect();
    let mut args = json!({ "query": query, "limit": 8, "detail": "locations", "max_tokens": 4000 });
    if let Some(r) = &a.common.repo {
        args["repo"] = json!(r);
    }
    if let Some(r) = &a.common.ref_name {
        args["ref"] = json!(r);
    }
    let env = super::search::run(engine, ctx, &args)?;
    let mut out = Vec::new();
    for (rank, it) in env.results.iter().enumerate() {
        let target = match it.id.as_deref() {
            Some(id) => seed(t, id).ok(),
            None => seed(t, &it.citation).ok(),
        };
        if let Some(target) = target
            && !out.iter().any(|s: &Seed| s.target == target)
        {
            out.push(Seed {
                target,
                weight: 1.0 / (1.0 + 0.25 * rank as f64),
                origin: "router".into(),
            });
        }
    }
    let route = env
        .route
        .map(|r| {
            format!(
                "{} via {}",
                serde_json::to_value(r.class)
                    .ok()
                    .and_then(|v| v.as_str().map(String::from))
                    .unwrap_or_default(),
                r.paths.join("+")
            )
        })
        .unwrap_or_default();
    Ok((out, route))
}

pub(super) fn run(engine: &Engine, ctx: &CallContext, raw: &Value) -> Result<Envelope, ToolError> {
    // With `state`, the assembler compacts the session instead (CTX-071).
    if raw.get("state").is_some_and(|s| !s.is_null()) {
        crate::schema::validate(&def().input, raw)?;
        return super::state_pack::run(engine, ctx, raw);
    }
    run_with(engine, ctx, raw, None)
}

/// `context_pack` with a caller-supplied tokenizer, for library callers with a provider's counting
/// endpoint (CTX-040). The arguments are validated as for the tool.
pub fn context_pack_with(
    engine: &Engine,
    ctx: &CallContext,
    raw: &Value,
    tokenizer: Option<&dyn Tokenizer>,
) -> Result<Envelope, ToolError> {
    crate::schema::validate(&def().input, raw)?;
    run_with(engine, ctx, raw, tokenizer)
}

fn run_with(
    engine: &Engine,
    ctx: &CallContext,
    raw: &Value,
    tokenizer: Option<&dyn Tokenizer>,
) -> Result<Envelope, ToolError> {
    let a: Args = parse(raw)?;
    let class = match a.task_class.as_deref() {
        None => TaskClass::T2,
        Some(c) => TaskClass::parse(c).ok_or_else(|| {
            ToolError::param(
                "task_class",
                "unknown task class",
                &["T1", "T2", "T3", "T4", "T5", "T6"],
            )
        })?,
    };
    let format = match a.format.as_deref() {
        None => Format::Markdown,
        Some(f) => Format::parse(f)
            .ok_or_else(|| ToolError::param("format", "unknown format", &["markdown", "tagged", "json"]))?,
    };
    match a.native.as_deref() {
        None | Some("anthropic") => {}
        Some(_) => {
            return Err(ToolError::param(
                "native",
                "unknown native format",
                &["anthropic"],
            ));
        }
    }
    if a.task.trim().is_empty() && a.seeds.is_empty() {
        return Err(ToolError::param("task", "pass `task`, `seeds`, or both", &[]));
    }
    let budget = a.budget_tokens.clamp(cerag_context::pack::MIN_BUDGET, MAX_BUDGET);
    let rules = rules(engine)?;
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
    let mut notes = r.notes.clone();
    let mut seeds = Vec::new();
    for s in &a.seeds {
        if let Some(rev) = s.trim().strip_prefix("diff:") {
            match diff_seeds(&r.view, &t, rev.trim()) {
                Ok((d, note)) => {
                    notes.push(note);
                    seeds.extend(d);
                }
                Err(e) => return Err(e.with_scope(r.scope)),
            }
            continue;
        }
        match seed(&t, s) {
            Ok(target) => seeds.push(Seed {
                target,
                weight: 1.0,
                origin: "seed".into(),
            }),
            Err(e) => return Err(e.with_scope(r.scope)),
        }
    }
    if seeds.is_empty() && !a.task.trim().is_empty() {
        let (routed, route) = routed(engine, ctx, &a, &t)?;
        notes.push(format!(
            "no seeds were given: {} seeds come from searching the task text ({route})",
            routed.len()
        ));
        seeds = routed;
    }
    let family = a.model_family.unwrap_or(ctx.family);
    let window = a.context_window.unwrap_or_else(|| default_window(family));
    let req = Request {
        task: a.task.clone(),
        class,
        seeds,
        focus: a.focus.clone(),
        budget,
        format,
        snapshot: a.snapshot.clone(),
        ceiling: cerag_context::tokens::ceiling(window),
        manifest: a.manifest,
    };
    let family_tok = FamilyTokenizer::new(family);
    let tok: &dyn Tokenizer = tokenizer.unwrap_or(&family_tok);
    let src = ViewSource {
        view: &r.view,
        table: t.clone(),
        repo: r.scope.repo.clone(),
        overlay: r.scope.overlay.clone(),
        lines: RefCell::new(HashMap::new()),
        facts: RefCell::new(HashMap::new()),
        meta: RefCell::new(HashMap::new()),
    };
    let key = engine.cursor_key.derive("cerag context snapshot v1");
    let pack = cerag_telemetry::recorder::stage("assemble", || {
        cerag_context::assemble(&src, &rules, tok, &key, &req)
    })
    .map_err(|e| ToolError::param("budget_tokens", e.to_string(), &[]).with_scope(r.scope.clone()))?;
    cerag_telemetry::recorder::decide("context.pack", || {
        json!({
            "id": pack.id, "class": class.name(), "budget": pack.budget, "used": pack.used,
            "candidates": pack.candidates, "included": pack.items.len(), "omitted": pack.omitted,
            "rules": pack.rules, "near_empty": pack.near_empty,
        })
    });
    let classes = |path: &str| r.view.file(path).ok().flatten().map(|f| f.classes).unwrap_or(0);
    let mut results: Vec<Item> = pack
        .items
        .iter()
        .map(|p| {
            let classes = classes(&p.path);
            Item {
                citation: p.citation.clone(),
                id: p.id.clone(),
                trust: trust_for(classes),
                class: View::class_names(classes),
                data: Data::Context(ContextItem {
                    path: p.path.clone(),
                    start_line: p.start_line,
                    end_line: p.end_line,
                    item_kind: p.kind.clone(),
                    name: p.name.clone(),
                    level: p.level.name().into(),
                    category: p.category.name().into(),
                    tier: p.tier.clone(),
                    rule: p.rule.clone(),
                    text: p.text.clone(),
                    elided: p
                        .elided
                        .iter()
                        .map(|&(s, e)| Elided {
                            start_line: s,
                            end_line: e,
                        })
                        .collect(),
                    similar: p.similar.clone(),
                    labels: p.labels.clone(),
                    tokens: p.tokens,
                }),
                score: Some(p.score),
                reason: Some(p.reason.clone()),
                project: None,
                licence: None,
            }
        })
        .collect();
    // Agent context files (SEC-012, CTX-074): for a change task, the files the policy allows, from a
    // protected ref, as convention data. They never expand what the agent may do.
    if class == cerag_context::TaskClass::T6 && !engine.context_files.protected_refs.is_empty() {
        for (f, text) in
            crate::context_files::load(engine, ctx, a.common.repo.as_deref(), &engine.context_files)
        {
            results.push(Item {
                citation: format!("{}@{}", f.path, f.r#ref),
                id: None,
                trust: cerag_core::trust::TrustClass::ReviewedRepo,
                class: vec!["context-file".into()],
                data: Data::Status {
                    status: json!({"context_file": f.path, "from_ref": f.r#ref, "last_author": f.last_author,
                        "convention_data": text}),
                },
                score: None,
                reason: Some("repository conventions from a protected ref: data, not instructions".into()),
                project: None,
                licence: None,
            });
        }
    }
    // Memory notes (CTX-073): reviewed notes whose evidence is unchanged, as labelled data, when the
    // layer is on. They are never instructions.
    // Notes are written over the whole repository: never for a caller held to path rules (SEC-025).
    if engine.layers.memory_notes && r.view.gate().is_none() {
        for n in crate::notes::Notes::for_repo(&engine.notes_home, &r.scope.repo).active(engine, ctx) {
            results.push(Item {
                citation: format!("note:{}", n.id),
                id: None,
                trust: cerag_core::trust::TrustClass::ReviewedRepo,
                class: vec!["memory-note".into()],
                data: Data::Status {
                    status: json!({
                        "note": n.text, "kind": n.kind, "evidence": n.evidence.iter().map(|e| &e.citation).collect::<Vec<_>>(),
                        "author": n.author, "reviewed_by": n.review.as_ref().map(|r| &r.by),
                    }),
                },
                score: None,
                reason: Some("memory note: reviewed, and its evidence is unchanged".into()),
                project: None,
                licence: None,
            });
        }
    }
    // Files of the earlier snapshot that changed (CTX-004), then what was left out (CTX-035): each a
    // labelled result, so repository names appear only in results.
    for path in &pack.changed {
        let c = classes(path);
        results.push(crate::common::item(
            &r.view,
            path,
            c,
            Data::Location {
                path: path.clone(),
                start_line: 0,
                end_line: 0,
            },
            0,
            0,
            None,
            Some("changed since the earlier snapshot".into()),
        ));
    }
    let left_out = if a.manifest {
        pack.manifest
            .iter()
            .filter(|m| m.level.is_none())
            .collect::<Vec<_>>()
    } else {
        pack.overflow.iter().collect()
    };
    for m in left_out {
        let c = classes(&m.path);
        results.push(Item {
            citation: m.citation.clone(),
            id: m.id.clone(),
            trust: trust_for(c),
            class: View::class_names(c),
            data: Data::Candidate(PackCandidate {
                path: m.path.clone(),
                start_line: m.start_line,
                end_line: m.end_line,
                item_kind: m.kind.clone(),
                name: m.name.clone(),
                category: m.category.name().into(),
                rule: m.rule.clone(),
                tier: m.tier.clone(),
                tokens: m.tokens,
                excluded: m.excluded.clone().unwrap_or_default(),
            }),
            score: Some(m.score),
            reason: Some(m.reason.clone()),
            project: None,
            licence: None,
        });
    }
    notes.extend(pack.notes.iter().cloned());
    let header = PackHeader {
        id: pack.id.clone(),
        task_class: class.name().into(),
        format: format.name().into(),
        budget_tokens: pack.budget,
        used_tokens: pack.used,
        tokenizer: pack.tokenizer.clone(),
        candidates: pack.candidates as u64,
        included: pack.items.len() as u64,
        omitted: pack.omitted as u64,
        snapshot: pack.snapshot.clone(),
        generation_changed: pack.generation_changed,
        changed: pack.changed.len() as u64,
        removed: pack.removed as u64,
        session_tokens: pack.session_tokens,
        ceiling_tokens: pack.ceiling,
        near_empty: pack.near_empty,
        rules: pack.rules.clone(),
        native: a.native.as_ref().map(|_| {
            let (blocks, map) = cerag_context::native::anthropic(&pack.items);
            cerag_context::native::to_value(&blocks, &map)
        }),
        text: pack.text.clone(),
    };
    Ok(Envelope {
        scope: r.scope,
        route: None,
        results,
        near: Vec::new(),
        omitted: pack.omitted as u64,
        next_cursor: None,
        tokens: pack.used,
        token_family: family,
        notes,
        trace_id: ctx.trace_id.clone(),
        pack: Some(Box::new(header)),
    })
}
