//! The read tools, their pinned definitions, and dispatch (TOOL-001, TOOL-002, TOOL-020, TOOL-042,
//! TOOL-066).

mod builds;
mod context_pack;
mod dependencies;
pub mod find_tools;
pub(crate) mod graph_common;
mod graph_tool;
mod history;
mod impact;
mod index_status;
mod issues;
mod open;
mod outline;
mod references;
mod repo_map;
mod search;
mod state_pack;
mod symbol;
mod target;
mod tests_tool;
mod tree;
mod validate;

use crate::engine::{CallContext, Engine};
use crate::envelope::{Envelope, ErrorCode, ToolError};
use serde_json::{Value, json};

pub use context_pack::{FamilyTokenizer, MAX_BUDGET as CONTEXT_MAX_BUDGET, context_pack_with};

/// Version of the tool contract: names, descriptions and schemas. Any change to the manifest needs a
/// new version (TOOL-066, INC-073, NFR-082): patch for wording, minor for added optional parameters or
/// tools, major for anything a client could break on.
pub const TOOLS_VERSION: &str = "1.11.0";

/// Prefix that namespaces tool names on the protocol (SEC-043).
pub const NAMESPACE: &str = "cerag_";

/// A tool profile (TOOL-047).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Profile {
    /// The small profile for agents with tight context (TOOL-001).
    Core,
    /// The default set of sixteen read tools.
    Full,
    /// The core tools and `find_tools`; every other tool is found, then callable (TOOL-062).
    Progressive,
}

impl Profile {
    /// Parses `core` or `full`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "core" => Some(Profile::Core),
            "full" => Some(Profile::Full),
            "progressive" => Some(Profile::Progressive),
            _ => None,
        }
    }

    /// Name.
    pub fn name(self) -> &'static str {
        match self {
            Profile::Core => "core",
            Profile::Full => "full",
            Profile::Progressive => "progressive",
        }
    }
}

/// One tool's definition.
#[derive(Debug, Clone)]
pub struct ToolDef {
    /// Operation name (the protocol name adds [`NAMESPACE`]).
    pub name: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Description written for models: what, when, when not, an example (TOOL-002).
    pub description: &'static str,
    /// Input schema.
    pub input: Value,
    /// In the `core` profile.
    pub core: bool,
}

type Run = fn(&Engine, &CallContext, &Value) -> Result<Envelope, ToolError>;

fn table() -> Vec<(ToolDef, Run)> {
    vec![
        (repo_map::def(), repo_map::run as Run),
        (tree::def(), tree::run as Run),
        (search::def(), search::run as Run),
        (outline::def(), outline::run as Run),
        (open::def(), open::run as Run),
        (symbol::def(), symbol::run as Run),
        (references::def(), references::run as Run),
        (history::def(), history::run as Run),
        (graph_tool::def(), graph_tool::run as Run),
        (dependencies::def(), dependencies::run as Run),
        (tests_tool::def(), tests_tool::run as Run),
        (impact::def(), impact::run as Run),
        (context_pack::def(), context_pack::run as Run),
        (validate::def(), validate::run as Run),
        (issues::def(), issues::run as Run),
        (index_status::def(), index_status::run as Run),
        (builds::def(), builds::run as Run),
        (find_tools::def(), find_tools::run as Run),
    ]
}

/// Tool definitions in a profile, in their fixed order (TOOL-060: deterministic order).
pub fn definitions(profile: Profile) -> Vec<ToolDef> {
    table()
        .into_iter()
        .map(|(d, _)| d)
        .filter(|d| loaded(profile, d))
        .map(|mut d| {
            // `open`'s line anchors are for the write profile, which agents use with `full`; core
            // stays within its token budget (TOOL-001) without them. The argument is still accepted.
            if matches!(profile, Profile::Core | Profile::Progressive)
                && d.name == "open"
                && let Some(p) = d.input.get_mut("properties").and_then(Value::as_object_mut)
            {
                p.remove("anchors");
            }
            d
        })
        .collect()
}

/// Definitions exposed by progressive discovery.
pub fn discoverable() -> Vec<ToolDef> {
    read_tools().into_iter().filter(|d| !d.core).collect()
}

/// All read operations except the discovery operation itself.
pub fn read_tools() -> Vec<ToolDef> {
    table()
        .into_iter()
        .map(|(d, _)| d)
        .filter(|d| d.name != find_tools::NAME)
        .collect()
}

/// Whether a profile loads a tool's definition.
fn loaded(profile: Profile, d: &ToolDef) -> bool {
    match profile {
        Profile::Core => d.core,
        Profile::Full => d.name != find_tools::NAME && !discovery_only(d.name),
        Profile::Progressive => d.core || d.name == find_tools::NAME,
    }
}

/// Whether a profile may call a tool: the progressive profile calls any tool it can find.
fn callable(profile: Profile, d: &ToolDef) -> bool {
    match profile {
        Profile::Progressive => true,
        _ => loaded(profile, d),
    }
}

/// The output schema every tool declares (TOOL-011, TOOL-043): an object. The full envelope schema is
/// published in `docs/tools/envelope.schema.json`. From tools 1.1.0 the required field names are not
/// repeated on every tool, which keeps the core profile within its 3,000 tokens with `references`.
pub fn output_schema() -> Value {
    json!({ "type": "object" })
}

/// Annotations of every read tool (TOOL-013, TOOL-042).
pub fn annotations() -> Value {
    json!({ "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false })
}

/// The pinned manifest: every tool definition, in order, with the contract version (TOOL-066).
pub fn manifest() -> Value {
    let tools: Vec<Value> = table()
        .into_iter()
        .map(|(d, _)| d)
        .map(|d| {
            json!({
                "name": format!("{NAMESPACE}{}", d.name),
                "title": d.title,
                "description": d.description,
                "inputSchema": d.input,
                "outputSchema": output_schema(),
                "annotations": annotations(),
                "profiles": if d.core {
                    json!(["core", "full", "progressive"])
                } else if !loaded(Profile::Full, &d) {
                    json!(["progressive"])
                } else {
                    json!(["full", "progressive"])
                },
            })
        })
        .collect();
    json!({ "version": TOOLS_VERSION, "tools": tools })
}

/// BLAKE3 of the manifest's canonical JSON (`serde_json` sorts object keys).
pub fn manifest_hash() -> String {
    blake3::hash(serde_json::to_string(&manifest()).unwrap_or_default().as_bytes())
        .to_hex()
        .to_string()
}

/// Whether a read operation is available only through the progressive profile.
pub fn discovery_only(name: &str) -> bool {
    operation(name) == builds::NAME
}

/// Strips the protocol namespace from a tool name.
pub fn operation(name: &str) -> &str {
    name.strip_prefix(NAMESPACE).unwrap_or(name)
}

/// Runs a tool: validates its arguments against the schema, then calls it (TOOL-046). The call, its
/// stage timings and its decision records go to the flight recorder (BP-57).
pub fn call(
    engine: &Engine,
    profile: Profile,
    name: &str,
    args: &Value,
    ctx: &CallContext,
) -> Result<Envelope, ToolError> {
    use cerag_telemetry::recorder::{self, Outcome};
    let op = operation(name);
    let started = std::time::Instant::now();
    let guard = recorder::begin(op, args);
    let mut result = dispatch(engine, profile, op, args, ctx);
    if let (Ok(env), Some(p)) = (&mut result, &engine.authors) {
        pseudonymise(env, p);
    }
    match &result {
        Ok(env) => {
            if let Some(c) = &engine.capture {
                let mut paths: Vec<String> = Vec::new();
                for i in &env.results {
                    let p = i
                        .citation
                        .rsplit_once('@')
                        .map_or(i.citation.as_str(), |(l, _)| l);
                    let p = match p.rsplit_once(':') {
                        Some((path, r)) if r.bytes().all(|b| b.is_ascii_digit() || b == b'-') => path,
                        _ => p,
                    };
                    if !paths.iter().any(|x| x == p) {
                        paths.push(p.to_string());
                    }
                }
                c.tool_call(&env.scope.repo, op, args, &paths);
            }
            let tool = [("tool", op)];
            // The latency objectives (NFR-001, BP-27) and the quality proxies (empty and stale answers).
            if let Some(o) = objective_op(op, args, env) {
                recorder::observe(
                    "objective.duration_ms",
                    &[("op", o)],
                    started.elapsed().as_secs_f64() * 1000.0,
                );
            }
            if env.results.is_empty() {
                recorder::count("tool.empty", &tool, 1);
            }
            if env.scope.freshness == crate::envelope::Freshness::Stale {
                recorder::count("tool.stale", &tool, 1);
            }
            recorder::observe("tool.tokens_returned", &tool, env.tokens as f64);
            recorder::observe("tool.results_returned", &tool, env.results.len() as f64);
            recorder::observe("tool.results_omitted", &tool, env.omitted as f64);
            if let Some(lag) = env.scope.lag_seconds {
                recorder::observe("index.lag_seconds", &[], lag as f64);
            }
            if args.get("cursor").is_some_and(|c| !c.is_null()) {
                recorder::count("tool.cursor_followed", &tool, 1);
            }
            let outcome = Outcome {
                ok: true,
                error_class: None,
                trace_id: env.trace_id.clone(),
                fields: json!({
                    "profile": profile.name(),
                    "generation": env.scope.generation,
                    "served_by": env.scope.served_by,
                    "freshness": env.scope.freshness,
                    "lag_commits": env.scope.lag_commits,
                    "lag_seconds": env.scope.lag_seconds,
                    "results": env.results.len(),
                    "omitted": env.omitted,
                    "result_tokens": env.tokens,
                    "cursor": args.get("cursor").is_some_and(|c| !c.is_null()),
                }),
            };
            guard.finish(outcome, || serde_json::to_value(env).unwrap_or_default());
        }
        Err(e) => {
            let class = serde_json::to_value(e.code)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "internal".into());
            let outcome = Outcome {
                ok: false,
                error_class: Some(class),
                trace_id: ctx.trace_id.clone(),
                fields: json!({ "profile": profile.name(), "parameter": e.parameter }),
            };
            guard.finish(outcome, || serde_json::to_value(e).unwrap_or_default());
        }
    }
    result
}

/// The latency objective a successful call counts towards (NFR-001): `search` by its mode or, for
/// `auto`, by the paths its route ran; the other covered tools by name.
pub fn objective_op(op: &str, args: &Value, env: &Envelope) -> Option<&'static str> {
    Some(match op {
        "search" => {
            let mode = args.get("mode").and_then(Value::as_str).unwrap_or("auto");
            let rerank = args.get("rerank").and_then(Value::as_bool).unwrap_or(false);
            let paths: Vec<&str> = env
                .route
                .as_ref()
                .map(|r| r.paths.iter().map(String::as_str).collect())
                .unwrap_or_default();
            let dense = matches!(mode, "semantic" | "hybrid")
                || paths.iter().any(|p| *p == "semantic" || *p == "dense");
            if dense && rerank {
                "search.hybrid_rerank"
            } else if dense {
                "search.hybrid"
            } else if mode == "symbol" || (mode == "auto" && paths == ["symbol"]) {
                "search.symbol"
            } else {
                "search.lexical"
            }
        }
        "open" => "open",
        "outline" => "outline",
        "references" => "references",
        "graph" => "graph",
        "impact" => "impact",
        "repo_map" => "repo_map",
        "context_pack" => "context_pack",
        "history" => "history",
        _ => return None,
    })
}

/// Replaces author identities with their pseudonyms (ING-047): commit and blame authors, symbol-change
/// authors, artefact entry authors, and personal owners (`@user`, e-mail addresses; teams are kept).
fn pseudonymise(env: &mut Envelope, p: &cerag_authz::Pseudonymiser) {
    use crate::envelope::Data;
    for it in &mut env.results {
        match &mut it.data {
            Data::Commit { author, .. }
            | Data::Blame { author, .. }
            | Data::SymbolChange { author, .. }
            | Data::Artefact { author, .. } => *author = p.author(author),
            Data::Owner { owner, .. } if !owner.contains('/') => {
                *owner = match owner.strip_prefix('@') {
                    Some(login) => format!("@{}", p.name(login)),
                    None => p.author(owner),
                };
            }
            _ => {}
        }
    }
}

fn dispatch(
    engine: &Engine,
    profile: Profile,
    op: &str,
    args: &Value,
    ctx: &CallContext,
) -> Result<Envelope, ToolError> {
    let Some((def, run)) = table()
        .into_iter()
        .find(|(d, _)| d.name == op && callable(profile, d))
    else {
        let names: Vec<&str> = definitions(profile).iter().map(|d| d.name).collect();
        let mut e = ToolError::new(
            ErrorCode::NotFound,
            format!("no tool named `{op}` in the {} profile", profile.name()),
        );
        e.parameter = Some("name".into());
        e.accepted = names.iter().map(|n| n.to_string()).collect();
        return Err(e);
    };
    cerag_telemetry::recorder::stage("validate", || crate::schema::validate(&def.input, args))?;
    run(engine, ctx, args)
}

/// Parses validated arguments into a tool's argument struct.
pub(crate) fn parse<T: serde::de::DeserializeOwned>(args: &Value) -> Result<T, ToolError> {
    let v = if args.is_null() { json!({}) } else { args.clone() };
    // Explicit nulls mean "default".
    let v = match v {
        Value::Object(o) => Value::Object(o.into_iter().filter(|(_, v)| !v.is_null()).collect()),
        v => v,
    };
    serde_json::from_value(v)
        .map_err(|e| ToolError::param("arguments", format!("invalid arguments: {e}"), &[]))
}

/// Symbol kinds accepted by `kinds` filters.
pub(crate) fn parse_kinds(kinds: &[String]) -> Result<Vec<cerag_facts::SymbolKind>, ToolError> {
    kinds
        .iter()
        .map(|k| {
            cerag_facts::SymbolKind::parse(k).ok_or_else(|| {
                let names: Vec<&str> = cerag_facts::SymbolKind::ALL.iter().map(|(_, n)| *n).collect();
                ToolError::param("kinds", format!("unknown symbol kind `{k}`"), &names)
            })
        })
        .collect()
}
