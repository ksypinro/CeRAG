//! The read tools from the shell (BP-11, TOOL-023): `search`, `open`, `tree`, `outline`, `symbol`,
//! `history`, `repo-map`, `index-status`, the generic `call`, `tools` and the MCP server `mcp`.
//!
//! Every command builds the same arguments an MCP client would send and runs them through `cerag-api`,
//! so the CLI and the protocol share operations and schemas. Output is the compact text rendering by
//! default and the structured envelope with `--json`. Exit codes are stable: 0 results, 1 no results,
//! 2 invalid parameters, 3 not found, 4 index unavailable or not fresh, 5 internal error.

use crate::index_cmd::{fail, open};
use cerag_api::{Api, Operations};
use cerag_daemon::client::{self, RemoteApi};
use cerag_daemon::paths::Layout;
use cerag_tools::cursor::CursorKey;
use cerag_tools::{CallContext, Engine, Profile, RepoTarget};
use serde_json::{Map, Value, json};
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Clone, Copy)]
enum Kind {
    Str,
    Int,
    Bool,
    List,
}

/// `(flag, argument, kind)`. Flags every command accepts are added by [`run`].
type Flags = &'static [(&'static str, &'static str, Kind)];

const COMMON: Flags = &[
    ("--ref", "ref", Kind::Str),
    ("--require-fresh", "require_fresh", Kind::Bool),
    ("--max-tokens", "max_tokens", Kind::Int),
    ("--cursor", "cursor", Kind::Str),
];

struct Parsed {
    args: Map<String, Value>,
    positional: Vec<String>,
    repo: PathBuf,
    name: Option<String>,
    json: bool,
    worktree: bool,
    no_daemon: bool,
    profile: Profile,
    profile_explicit: bool,
    write: bool,
}

fn parse(argv: &[&str], flags: Flags) -> Result<Parsed, String> {
    let mut p = Parsed {
        args: Map::new(),
        positional: Vec::new(),
        repo: PathBuf::from("."),
        name: None,
        json: false,
        worktree: false,
        no_daemon: std::env::var_os("CERAG_NO_DAEMON").is_some_and(|v| !v.is_empty() && v != "0"),
        profile: Profile::Full,
        profile_explicit: false,
        write: false,
    };
    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .map(|s| s.to_string())
                .ok_or_else(|| format!("`{a}` needs a value"))
        };
        match *a {
            "--json" => p.json = true,
            "--worktree" => p.worktree = true,
            "--no-daemon" => p.no_daemon = true,
            "--write" => p.write = true,
            "--repo" => p.repo = PathBuf::from(value()?),
            "--name" => p.name = Some(value()?),
            "--profile" => {
                p.profile_explicit = true;
                let v = value()?;
                p.profile = Profile::parse(&v)
                    .ok_or(format!("unknown profile `{v}`; use core, full or progressive"))?;
            }
            f if f.starts_with('-') && f.len() > 1 => {
                let Some((_, key, kind)) = flags.iter().chain(COMMON).find(|(n, _, _)| *n == f) else {
                    return Err(format!("unknown option `{f}`"));
                };
                match kind {
                    Kind::Bool => {
                        p.args.insert(key.to_string(), json!(true));
                    }
                    Kind::Str => {
                        p.args.insert(key.to_string(), json!(value()?));
                    }
                    Kind::Int => {
                        let v = value()?;
                        let n: u64 = v
                            .parse()
                            .map_err(|_| format!("`{f}` needs a number, got `{v}`"))?;
                        p.args.insert(key.to_string(), json!(n));
                    }
                    Kind::List => {
                        let v = value()?;
                        p.args
                            .entry(key.to_string())
                            .or_insert_with(|| json!([]))
                            .as_array_mut()
                            .expect("list")
                            .push(json!(v));
                    }
                }
            }
            s => p.positional.push(s.to_string()),
        }
    }
    Ok(p)
}

/// An API over the local index for the repository at `p.repo`.
fn api(p: &Parsed) -> Result<Api, String> {
    local_api(&p.repo, p.name.clone(), p.profile, p.worktree)
}

/// An API over the local index for one repository, served from this process.
pub(crate) fn local_api(
    repo: &std::path::Path,
    name: Option<String>,
    profile: Profile,
    worktree: bool,
) -> Result<Api, String> {
    let mut target = RepoTarget::local(repo).map_err(|e| format!("{}: {e}", repo.display()))?;
    if let Some(n) = name {
        target.name = n;
    }
    let idx = open()?;
    let key_path = Layout::from_env().cursor_key();
    let key = CursorKey::load_or_create(&key_path).map_err(|e| format!("{}: {e}", key_path.display()))?;
    let mut engine = Engine::new(idx, key, vec![target]);
    engine.live_only = worktree;
    Ok(Api::new(engine, profile))
}

/// The daemon's operations for this repository, when a daemon of this build is already running.
/// One-shot commands never start a daemon; `cerag mcp` does.
fn remote(p: &Parsed, program: Option<PathBuf>) -> Option<RemoteApi> {
    // While a run bundle is being recorded, tools run in this process so the bundle is complete.
    if p.worktree || p.no_daemon || cerag_telemetry::recorder::global().dir().is_some() {
        return None;
    }
    let root = std::fs::canonicalize(&p.repo).ok()?;
    Some(RemoteApi {
        layout: Layout::from_env(),
        repo: root,
        name: p.name.clone(),
        profile: p.profile,
        program,
    })
}

fn execute(p: &mut Parsed, tool: &str, args: Value) -> ExitCode {
    if !p.profile_explicit && cerag_tools::tools::discovery_only(tool) {
        p.profile = Profile::Progressive;
    }
    let layout = Layout::from_env();
    let api: Box<dyn Operations> = match remote(p, None).filter(|_| client::running(&layout).is_some()) {
        Some(r) => Box::new(r),
        None => match api(p) {
            Ok(a) => Box::new(a),
            Err(e) => return fail(e),
        },
    };
    print(p, api.call(tool, &args, &CallContext::default(), None))
}

fn print(p: &Parsed, r: cerag_api::Response) -> ExitCode {
    if p.json {
        println!("{}", serde_json::to_string(&r.structured).unwrap_or_default());
    } else if r.is_error {
        eprint!("{}", r.text);
    } else {
        print!("{}", r.text);
    }
    ExitCode::from(r.exit_code)
}

fn one_positional(p: &mut Parsed, key: &str, usage: &str) -> Result<(), String> {
    match p.positional.len() {
        0 => Ok(()),
        1 => {
            let v = p.positional.remove(0);
            p.args.insert(key.to_string(), json!(v));
            Ok(())
        }
        _ => Err(format!("unexpected argument `{}`\n{usage}", p.positional[1])),
    }
}

/// Runs a tool command.
pub fn run(tool: &str, argv: &[&str]) -> ExitCode {
    let (flags, positional, usage): (Flags, &str, &str) = match tool {
        "search" => (
            &[
                ("--mode", "mode", Kind::Str),
                ("-i", "ignore_case", Kind::Bool),
                ("--ignore-case", "ignore_case", Kind::Bool),
                ("-w", "__word", Kind::Bool),
                ("--path", "paths", Kind::List),
                ("--lang", "languages", Kind::List),
                ("--exclude", "exclude", Kind::List),
                ("--kind", "kinds", Kind::List),
                ("--limit", "limit", Kind::Int),
                ("--detail", "detail", Kind::Str),
                ("--focus", "__focus", Kind::List),
            ],
            "query",
            "cerag search QUERY [--mode auto|path|literal|regex|symbol|ranked] [-i] [-w] [--path GLOB]... \
[--lang L]... [--exclude test|generated|vendored|docs]... [--kind K]... [--limit N] [--detail D] [--json]",
        ),
        "open" => (
            &[
                ("--context", "context_lines", Kind::Int),
                ("--elide", "elide", Kind::Bool),
                ("--detail", "detail", Kind::Str),
            ],
            "target",
            "cerag open TARGET [--context N] [--elide] [--detail D] [--cursor C] [--json]",
        ),
        "tree" => (
            &[
                ("--depth", "depth", Kind::Int),
                ("--class", "include_classes", Kind::List),
            ],
            "path",
            "cerag tree [PATH] [--depth N] [--class C]... [--json]",
        ),
        "outline" => (
            &[
                ("--depth", "depth", Kind::Int),
                ("--kind", "kinds", Kind::List),
                ("--detail", "detail", Kind::Str),
            ],
            "path",
            "cerag outline PATH [--depth N] [--kind K]... [--json]",
        ),
        "symbol" => (
            &[
                ("--kind", "kinds", Kind::List),
                ("--path", "path", Kind::Str),
                ("--limit", "limit", Kind::Int),
                ("--detail", "detail", Kind::Str),
            ],
            "name",
            "cerag symbol NAME|ID [--kind K]... [--path GLOB] [--limit N] [--json]",
        ),
        "history" => (
            &[
                ("--mode", "mode", Kind::Str),
                ("--blame", "__blame", Kind::Bool),
                ("--since", "since", Kind::Str),
                ("--until", "until", Kind::Str),
                ("--limit", "limit", Kind::Int),
            ],
            "target",
            "cerag history [TARGET] [--mode log|blame|diff|cochange] [--blame] [--since DATE] [--until DATE] [--limit N] [--json]",
        ),
        "repo_map" => (
            &[
                ("--focus", "focus", Kind::Str),
                ("--budget", "budget_tokens", Kind::Int),
            ],
            "focus",
            "cerag repo-map [FOCUS] [--budget TOKENS] [--json]",
        ),
        "index_status" => (&[], "", "cerag index-status [--json]"),
        "references" => (
            &[
                ("--role", "roles", Kind::List),
                ("--min-tier", "min_tier", Kind::Str),
                ("--show-hidden", "show_hidden", Kind::Bool),
                ("--group-by", "group_by", Kind::Str),
                ("--limit", "limit", Kind::Int),
            ],
            "symbol",
            "cerag references ID|NAME|PATH [--role call|reference|import|instantiate|inherit|override]... \
[--min-tier resolved|candidate|exact] [--show-hidden] [--group-by file|symbol|project] [--limit N] [--json]",
        ),
        "graph" => (
            &[
                ("--relation", "relation", Kind::Str),
                ("--depth", "depth", Kind::Int),
                ("--min-tier", "min_tier", Kind::Str),
                ("--show-hidden", "show_hidden", Kind::Bool),
                ("--limit", "limit", Kind::Int),
                ("--project", "project", Kind::Str),
            ],
            "symbol",
            "cerag graph ID|NAME|PATH --relation callers|callees|supertypes|subtypes|overrides|implementations|imports|imported_by|services|service_users \
[--depth N] [--min-tier resolved|candidate|exact] [--show-hidden] [--project P] [--limit N] [--json]",
        ),
        "dependencies" => (
            &[
                ("--direction", "direction", Kind::Str),
                ("--transitive", "transitive", Kind::Bool),
                ("--no-external", "__no_external", Kind::Bool),
                ("--limit", "limit", Kind::Int),
            ],
            "target",
            "cerag dependencies [PROJECT|PACKAGE|PATH] [--direction out|in] [--transitive] [--no-external] [--limit N] [--json]",
        ),
        "builds" => (
            &[
                ("--commit", "commit", Kind::Str),
                ("--run", "run", Kind::Str),
                ("--status", "status", Kind::Str),
                ("--job", "job", Kind::Str),
                ("--limit", "limit", Kind::Int),
            ],
            "",
            "cerag builds (--commit SHA | --run ID) [--status STATUS] [--job NAME] [--limit N] [--json]",
        ),
        "tests" => (
            &[
                ("--depth", "depth", Kind::Int),
                ("--limit", "limit", Kind::Int),
                ("--project", "project", Kind::Str),
                ("--include-history", "include_history", Kind::Bool),
                ("--history-window", "history_window", Kind::Int),
            ],
            "symbol",
            "cerag tests ID|NAME|PATH [--depth 1-3] [--include-history] [--project P] [--limit N] [--json]",
        ),
        "impact" => (
            &[
                ("--depth", "depth", Kind::Int),
                ("--min-tier", "min_tier", Kind::Str),
                ("--show-hidden", "show_hidden", Kind::Bool),
                ("--limit", "limit", Kind::Int),
                ("--project", "project", Kind::Str),
            ],
            "symbol",
            "cerag impact ID|NAME|PATH [--depth N] [--min-tier candidate|resolved|exact] [--show-hidden] [--project P] [--limit N] [--json]",
        ),
        "context_pack" => (
            &[
                ("--class", "task_class", Kind::Str),
                ("--seed", "seeds", Kind::List),
                ("--focus", "focus", Kind::List),
                ("--budget", "budget_tokens", Kind::Int),
                ("--format", "format", Kind::Str),
                ("--family", "model_family", Kind::Str),
                ("--window", "context_window", Kind::Int),
                ("--snapshot", "snapshot", Kind::Str),
                ("--manifest", "manifest", Kind::Bool),
                ("--native", "native", Kind::Str),
                ("--rules", "__rules", Kind::Str),
            ],
            "task",
            "cerag context [TASK] [--class T1-T6] [--seed ID|PATH|CITATION|key:NAME|diff:REV]... [--focus PATH]... \
[--budget TOKENS] [--format markdown|tagged|json] [--family generic|claude|gpt|gemini] [--window TOKENS] \
[--snapshot TOKEN] [--manifest] [--native anthropic] [--rules FILE] [--json]",
        ),
        "validate" => (
            &[
                ("--class", "task_class", Kind::Str),
                ("--limit", "limit", Kind::Int),
            ],
            "__file",
            "cerag validate [FILE|-] [--class T1-T6] [--limit N] [--json]",
        ),
        "issues" => (
            &[
                ("--query", "query", Kind::Str),
                ("--number", "number", Kind::Int),
                ("--kind", "kind", Kind::Str),
                ("--state", "state", Kind::Str),
                ("--label", "label", Kind::Str),
                ("--author", "author", Kind::Str),
                ("--limit", "limit", Kind::Int),
            ],
            "query",
            "cerag issues [QUERY] [--number N] [--kind pull_request|issue] [--state open|closed|merged] \
[--label L] [--author A] [--limit N] [--json]",
        ),
        _ => return fail(format!("unknown tool `{tool}`")),
    };
    // `--regex` and `--ranked`/`--symbol` are shorthands kept from BP-09.
    let argv: Vec<&str> = argv
        .iter()
        .flat_map(|a| match *a {
            "--regex" => vec!["--mode", "regex"],
            "--ranked" => vec!["--mode", "ranked"],
            "--symbol" => vec!["--mode", "symbol"],
            other => vec![other],
        })
        .collect();
    let mut p = match parse(&argv, flags) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("cerag: {e}\n{usage}");
            return ExitCode::from(2);
        }
    };
    if !positional.is_empty()
        && let Err(e) = one_positional(&mut p, positional, usage)
    {
        eprintln!("cerag: {e}");
        return ExitCode::from(2);
    }
    // A symbol id (`path#Name`) or a path (with a `/`; `./setup.py` for the root) goes to `symbol`;
    // anything else is a name.
    if matches!(tool, "references" | "graph" | "tests" | "impact")
        && let Some(v) = p.args.remove("symbol")
    {
        let is_id = v.as_str().is_some_and(|s| s.contains('#') || s.contains('/'));
        p.args.insert(if is_id { "symbol" } else { "name" }.into(), v);
    }
    if tool == "symbol"
        && let Some(v) = p.args.remove("name")
    {
        let key = if v.as_str().is_some_and(|s| s.contains('#')) {
            "symbol"
        } else {
            "name"
        };
        p.args.insert(key.into(), v);
    }
    if p.args.remove("__blame").is_some() {
        p.args.insert("mode".into(), json!("blame"));
    }
    p.args.remove("__focus");
    if p.args.remove("__no_external").is_some() {
        p.args.insert("external".into(), json!(false));
    }
    if tool == "graph" && !p.args.contains_key("relation") {
        eprintln!("cerag: --relation is required\n{usage}");
        return ExitCode::from(2);
    }
    if p.args.remove("__word").is_some() {
        // Whole words: a regex with word boundaries around the escaped text.
        let q = p
            .args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        p.args
            .insert("query".into(), json!(format!(r"\b{}\b", regex_escape(&q))));
        p.args.insert("mode".into(), json!("regex"));
    }
    if matches!(tool, "references" | "graph" | "tests" | "impact")
        && !p.args.contains_key("symbol")
        && !p.args.contains_key("name")
    {
        eprintln!("cerag: a symbol id, name or path is required\n{usage}");
        return ExitCode::from(2);
    }
    if (tool == "search" || tool == "open") && !p.args.contains_key(positional) && positional != "focus" {
        eprintln!("cerag: a {positional} is required\n{usage}");
        return ExitCode::from(2);
    }
    if tool == "outline" && !p.args.contains_key("path") {
        eprintln!("cerag: a path is required\n{usage}");
        return ExitCode::from(2);
    }
    // The answer to validate comes from a file, or from standard input (`-` or no file).
    if tool == "validate" {
        let src = p
            .args
            .remove("__file")
            .and_then(|v| v.as_str().map(String::from))
            .unwrap_or_else(|| "-".into());
        let text = if src == "-" {
            let mut s = String::new();
            match std::io::Read::read_to_string(&mut std::io::stdin(), &mut s) {
                Ok(_) => s,
                Err(e) => return fail(format!("standard input: {e}")),
            }
        } else {
            match std::fs::read_to_string(&src) {
                Ok(s) => s,
                Err(e) => return fail(format!("{src}: {e}")),
            }
        };
        p.args.insert("text".into(), json!(text));
    }
    if tool == "context_pack" && !p.args.contains_key("task") && !p.args.contains_key("seeds") {
        eprintln!("cerag: a task or a --seed is required\n{usage}");
        return ExitCode::from(2);
    }
    // Another rule file is evaluated in this process, never by a daemon with its own rules (CTX-015).
    if let Some(path) = p.args.remove("__rules") {
        let path = PathBuf::from(path.as_str().unwrap_or_default());
        let rules = match cerag_context::Rules::load(&path) {
            Ok(r) => r,
            Err(e) => return fail(e.to_string()),
        };
        let mut api = match api(&p) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        match std::sync::Arc::get_mut(&mut api.engine) {
            Some(e) => e.context_rules = Some(std::sync::Arc::new(rules)),
            None => return fail("the engine is shared; run without a daemon"),
        }
        let args = Value::Object(p.args.clone());
        return print(&p, api.call(tool, &args, &CallContext::default(), None));
    }
    let args = Value::Object(p.args.clone());
    execute(&mut p, tool, args)
}

fn regex_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// `cerag call TOOL JSON`: any tool with raw arguments, exactly as a protocol client sends them.
pub fn call(argv: &[&str]) -> ExitCode {
    let mut p = match parse(argv, &[]) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let (tool, raw) = match p.positional.as_slice() {
        [t] => (t.clone(), "{}".to_string()),
        [t, a] => (t.clone(), a.clone()),
        _ => {
            eprintln!("cerag: usage: cerag call TOOL [JSON] [--repo DIR] [--json]");
            return ExitCode::from(2);
        }
    };
    let args: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("cerag: the arguments are not JSON: {e}");
            return ExitCode::from(2);
        }
    };
    p.positional.clear();
    execute(&mut p, &tool, args)
}

/// `cerag tools [--profile core|full|progressive] [--json]`: the pinned tool definitions.
pub fn list(argv: &[&str]) -> ExitCode {
    let p = match parse(argv, &[]) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    if p.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&cerag_tools::manifest()).unwrap_or_default()
        );
        return ExitCode::SUCCESS;
    }
    println!(
        "tools {} · manifest {}",
        cerag_tools::TOOLS_VERSION,
        cerag_tools::manifest_hash()
    );
    for d in cerag_tools::definitions(p.profile) {
        println!(
            "{:<14} {}{}",
            d.name,
            d.title,
            if d.core { "" } else { "  (full profile)" }
        );
    }
    ExitCode::SUCCESS
}

/// `cerag mcp [--repo DIR] [--name REPO] [--profile core|full|progressive] [--no-daemon]`: serve MCP over stdio.
///
/// By default this is a thin client of the shared daemon (BP-12), started if none runs, so every agent
/// on the machine shares one index and one set of caches. `--no-daemon` (or `CERAG_NO_DAEMON=1`)
/// serves from this process; so does a daemon that cannot start, with a note on standard error.
pub fn mcp(argv: &[&str]) -> ExitCode {
    if let ["--write", "--run", id] | ["--run", id, "--write"] = argv {
        return crate::run_cmd::mcp_external(id);
    }
    let p = match parse(argv, &[]) {
        Ok(p) if p.positional.is_empty() => p,
        Ok(p) => return fail(format!("unexpected argument `{}`", p.positional[0])),
        Err(e) => return fail(e),
    };
    // The write profile is served only when asked for (TOOL-022), from this process.
    if p.write {
        let api = match api(&p) {
            Ok(a) => a,
            Err(e) => return fail(e),
        };
        let session = match crate::write_cmd::session(&p.repo) {
            Ok(s) => s,
            Err(e) => return fail(e),
        };
        return match cerag_mcp::serve_stdio(cerag_api::WithWrite::new(api, session)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(format!("mcp: {e}")),
        };
    }
    let program = std::env::current_exe().ok();
    if let (Some(r), Some(prog)) = (remote(&p, program.clone()), program) {
        match client::ensure(&r.layout, &prog).and_then(|_| r.watch()) {
            Ok(()) => {
                return match cerag_mcp::serve_stdio(r) {
                    Ok(()) => ExitCode::SUCCESS,
                    Err(e) => fail(format!("mcp: {e}")),
                };
            }
            Err(e) => eprintln!("cerag: daemon unavailable ({e}); serving from this process"),
        }
    }
    let api = match api(&p) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    match cerag_mcp::serve_stdio(api) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(format!("mcp: {e}")),
    }
}

/// `cerag mcp --http ADDR [--profile core|full|progressive] [--config FILE] [--serve NAME=PATH]...`: MCP over
/// Streamable HTTP (server mode), served from this process.
///
/// Without `--config`, only a loopback address is served and there is no authentication. With a
/// server configuration that has an `[auth]` section (BP-24), every request needs a bearer token
/// from a configured issuer, calls see only the repositories their caller may read (permissions
/// mirrored by `cerag server run` into the tenant's catalogue), and every call is audited there.
/// `--serve` names each repository served, by catalogue name and working tree, over the local index.
pub fn mcp_http(argv: &[&str]) -> ExitCode {
    const USAGE: &str = "usage: cerag mcp --http ADDR [--profile core|full|progressive] [--config FILE] [--serve NAME=PATH]...";
    let Some((addr, rest)) = argv.split_first() else {
        return fail(USAGE);
    };
    let addr: std::net::SocketAddr = match addr.parse() {
        Ok(a) => a,
        Err(_) => return fail(format!("`{addr}` is not an address such as 127.0.0.1:8765")),
    };
    let (mut config, mut serve, mut kept) = (None, Vec::new(), Vec::new());
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match *a {
            "--config" => match it.next() {
                Some(c) => config = Some(*c),
                None => return fail(USAGE),
            },
            "--serve" => match it.next().and_then(|v| v.split_once('=')) {
                Some((n, path)) => serve.push((n.to_string(), PathBuf::from(path))),
                None => return fail("--serve takes NAME=PATH"),
            },
            other => kept.push(other),
        }
    }
    let p = match parse(&kept, &[]) {
        Ok(p) if p.positional.is_empty() => p,
        Ok(p) => return fail(format!("unexpected argument `{}`", p.positional[0])),
        Err(e) => return fail(e),
    };
    let api = if serve.is_empty() {
        api(&p)
    } else {
        served_api(&serve, p.profile)
    };
    let api = match api {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let auth = match config.map(|c| http_auth(std::path::Path::new(c))).transpose() {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    if auth.is_some() {
        // Run bundles would copy repository content outside the permission model.
        cerag_telemetry::recorder::global().set_enabled(false);
    }
    match cerag_mcp::serve_http_blocking(api, addr, auth) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(format!("mcp: {e}")),
    }
}

/// An API over several repositories in the local index, each under its catalogue name.
fn served_api(serve: &[(String, PathBuf)], profile: Profile) -> Result<Api, String> {
    let targets = serve
        .iter()
        .map(|(name, path)| {
            let root = std::fs::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(RepoTarget {
                root,
                name: name.clone(),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let idx = open()?;
    let key_path = Layout::from_env().cursor_key();
    let key = CursorKey::load_or_create(&key_path).map_err(|e| format!("{}: {e}", key_path.display()))?;
    Ok(Api::new(Engine::new(idx, key, targets), profile))
}

/// The resource server for a server configuration: validators, permissions and audit in the tenant's
/// catalogue, and author pseudonyms when the policy asks.
fn http_auth(path: &std::path::Path) -> Result<std::sync::Arc<cerag_mcp::auth::HttpAuth>, String> {
    use std::sync::Arc;
    let cfg = cerag_server::config::ServerConfig::load(path)?;
    let auth = cfg
        .auth
        .clone()
        .ok_or("the configuration has no [auth] section")?;
    let catalog = Arc::new(cfg.catalog()?);
    let fetch = cerag_server::resource::fetcher(None)?;
    let validators = cerag_server::resource::validators(&auth, &fetch)?;
    let resolver = Arc::new(cerag_server::resource::resolver(&cfg, catalog.clone())?);
    Ok(Arc::new(cerag_mcp::auth::HttpAuth::new(
        auth,
        validators,
        resolver,
        catalog.clone(),
        catalog.tenant_id(),
    )))
}

/// `cerag explain edge FROM TO | rank QUERY PATH | absent PATH` (TOOL-021, GRA-082): for people and
/// evaluation tooling; agents are not offered it.
pub fn explain(op: &str, argv: &[&str]) -> ExitCode {
    let flags: Flags = &[("--mode", "mode", Kind::Str), ("-i", "ignore_case", Kind::Bool)];
    let p = match parse(argv, flags) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    let api = match api(&p) {
        Ok(a) => a,
        Err(e) => return fail(e),
    };
    let engine = &api.engine;
    let result = match (op, p.positional.as_slice()) {
        ("edge", [from, to]) => cerag_tools::explain::edge(engine, from, to),
        ("rank", [query, path]) => {
            let mut args = p.args.clone();
            args.insert("query".into(), json!(query));
            args.insert("limit".into(), json!(50));
            cerag_tools::explain::rank(engine, &Value::Object(args), path)
        }
        ("absent", [path]) => cerag_tools::explain::absent(engine, path),
        _ => {
            eprintln!(
                "cerag: usage: cerag explain edge FROM TO | explain rank QUERY PATH [--mode M] [-i] | explain absent PATH \
[--repo DIR] [--json]"
            );
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(v) if p.json => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            ExitCode::SUCCESS
        }
        Ok(v) => {
            print!("{}", explain_text(op, &v));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprint!("{}", cerag_tools::render::error(&e));
            ExitCode::from(e.code.exit_code())
        }
    }
}

fn explain_text(op: &str, v: &Value) -> String {
    let mut out = String::new();
    let s = |x: &Value| x.as_str().map(String::from).unwrap_or_else(|| x.to_string());
    match op {
        "edge" => {
            let edges = v["edges"].as_array().cloned().unwrap_or_default();
            if edges.is_empty() {
                out.push_str("no direct edge\n");
                for e in v["path"].as_array().into_iter().flatten() {
                    out.push_str(&format!(
                        "  {} -[{} {}]-> {}  ({}; {})\n",
                        s(&e["from"]),
                        s(&e["kind"]),
                        s(&e["tier"]),
                        s(&e["to"]),
                        s(&e["rule"]),
                        s(&e["evidence"])
                    ));
                }
            }
            for e in edges {
                out.push_str(&format!(
                    "{} -[{} {}]-> {}\n  rule: {} ({})\n  evidence: {}\n",
                    s(&e["from"]),
                    s(&e["kind"]),
                    s(&e["tier"]),
                    s(&e["to"]),
                    s(&e["rule"]),
                    s(&e["because"]),
                    s(&e["evidence"])
                ));
                if let Some(l) = e["line"].as_str() {
                    out.push_str(&format!("  > {l}\n"));
                }
                out.push_str(&format!("  extractor: {}\n", s(&e["extractor"])));
            }
        }
        "rank" => {
            out.push_str(&format!("{}\n", s(&v["verdict"])));
            out.push_str(&format!(
                "route: {} via {}\n",
                s(&v["route"]["class"]),
                v["route"]["paths"]
            ));
            for r in v["retrieval"].as_array().into_iter().flatten() {
                out.push_str(&format!(
                    "  {}: rank {} of {}, score {}\n",
                    s(&r["path"]),
                    s(&r["rank"]),
                    s(&r["candidates"]),
                    s(&r["score"])
                ));
            }
            out.push_str(&format!(
                "fused: rank {} of {}, score {}\npage: limit {}, stopped by {}\n",
                s(&v["fused"]["rank"]),
                s(&v["fused"]["count"]),
                s(&v["fused"]["score"]),
                s(&v["page"]["limit"]),
                s(&v["page"]["stopped_by"])
            ));
        }
        _ => {
            out.push_str(&format!("{}\n", s(&v["verdict"])));
            if let Some(o) = v.as_object() {
                for (k, x) in o {
                    if k != "verdict" {
                        out.push_str(&format!("  {k}: {x}\n"));
                    }
                }
            }
        }
    }
    out
}
