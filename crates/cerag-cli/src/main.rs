//! The `cerag` command-line binary.
//!
//! BP-01 ships `--version`, `--help` and `flags list`; BP-02 adds `config check` and `config schema`;
//! BP-06 adds `index`, `generations`, `rollback` and `gc`; BP-07 adds `explain file` and `show`; BP-08
//! adds `outline` and the hidden `__parse-worker` mode; BP-09 adds `search`; BP-10 adds `watch`,
//! `status`, `snapshot`, `snapshots` and `restore`; BP-11 moves `search` and `outline` onto the tool API
//! and adds `open`, `tree`, `symbol`, `history`, `repo-map`, `index-status`, `call`, `tools` and `mcp`;
//! BP-12 adds `daemon`, `doctor` and `update`, and makes `mcp` a client of the shared daemon; BP-57
//! adds the flight recorder (`CERAG_RECORD`), `replay` and `debug`; BP-14 adds `graph`; BP-15 adds
//! `references` and `dependencies`; BP-16 adds `tests`, `impact` and the `history` modes `diff` and
//! `cochange`; BP-17 adds `graph projects` and project arguments; BP-18 adds `graph rank-ablation`; BP-19
//! adds `context`; BP-20 adds `validate`; BP-21 adds `graph accuracy`; BP-22 adds `catalog backup`,
//! `catalog restore` and `rollback --extractor`.

mod admin_cmd;
mod background_cmd;
mod buildenv_cmd;
mod chunk_cmd;
mod ci_cmd;
mod codemode_cmd;
mod config_cmd;
mod daemon_cmd;
mod debug_cmd;
mod derived_cmd;
mod doctor_cmd;
mod eval_cmd;
mod explain_cmd;
mod fleet_cmd;
mod graph_cmd;
mod hybrid_cmd;
mod index_cmd;
mod infer_cmd;
mod issues_cmd;
mod live_graph;
mod models_cmd;
mod notes_cmd;
mod observe_cmd;
mod policy_gate;
mod precise_cmd;
mod propose_cmd;
mod rank_cmd;
mod registry_live;
mod run_cmd;
mod runtime_cmd;
mod sandbox_cmd;
mod server_cmd;
mod shadow_cmd;
mod tools_cmd;
mod verify_attest;
mod verify_cmd;
mod verify_judges;
mod worktree_cmd;
mod write_cmd;

use cerag_core::flags::{FlagScope, REGISTRY};
use std::process::ExitCode;

const USAGE: &str = "\
Usage: cerag <command>

Commands:
  run start|status|cancel|resume|drive|replay ...
  propose drill RUN --repo OWNER/NAME --category NAME --host github
  propose drill RUN --repo OWNER/NAME --category NAME --host fake --bare DIR
                 Manage a local offline change run
  config check [PATH] [--explain]
                 Validate PATH/.cerag.yaml and show what would be indexed
                 (--explain lists every file that is not plain source, and why)
  config schema  Print the JSON Schema for .cerag.yaml
  index [PATH] [--rev REV] [--ref NAME] [--name REPO] [--embed local[:DIMS]] [--precise FILE]
                 Publish a generation for a commit (default HEAD) and move the ref to it
  generations [PATH] [--name REPO]
                 List a repository's refs and generations
  rollback [PATH] --ref NAME [--to GENERATION] [--name REPO]
                 Point a ref back at its previous (or the given) generation
  gc [--keep N] [--grace-secs S]
                 Delete generations and objects no ref still needs
  rollback --extractor EXTRACTOR [--scope repo|all]
                 Roll back every ref whose generation that extractor built
  catalog backup FILE
                 Write the catalogue as a dump file (segments stay in the store)
  catalog restore FILE
                 Load a dump into an empty catalogue (a fresh CERAG_HOME)
  catalog migrate POSTGRES_URL TENANT
                 Create a tenant's schema and apply the server catalogue's migrations
  rank promote MODEL_DIR ARTIFACT | rank rollback MODEL_DIR
                 Move the local trace ranker pointer for new engines
  hybrid publish|serve|pull ...
                 Reuse per-file segments with path obfuscation and proof of possession
  server run --config FILE
                 The event pipeline: webhook gateway, workers and reconciliation (BP-23)
  server migrate --config FILE
                 Apply the catalogue's schema migrations (server configuration file)
  server gc --config FILE
                 Garbage-collect a tenant's server storage (Postgres and object storage)
  server admin status|pause|resume|reindex|rollback|canary|audit|migrate --config FILE ...
                 Operate the index: watermarks, pause, re-index, rollback by version, canaries,
                 the audit sampler, side-by-side migrations (BP-25)
  observe rules|slo|explain ...
                 Objectives' alert rules and dashboards, objective status from recorded metrics,
                 a query's explanation records (BP-27)
  cost showback|budgets|reconcile|storage ...
                 The cost ledger as showback, budget alerts, invoice reconciliation, storage
                 attribution (BP-27)
  server node --config FILE
                 Serve this process's query node: shards from object storage through the cold tier (BP-26)
  server fleet status|packages|capacity ...
                 The shard map, the package catalogue (sync, find) and the capacity model (BP-26)
  server audit verify|export --config FILE [--after SEQ] [--out FILE]
                 Check the audit log's hash chain, or export it as JSON Lines
  server delete repo NAME|tenant --config FILE --yes [--audit-export FILE]
                 Delete everything derived from a repository or a tenant, with a report
  server break-glass grant|list|revoke --config FILE ...
                 Time-limited, audited operator access to repository content
  server paths set|show|remove [NAME] --config FILE ...
                 Path-level permissions inside a repository, served from per-audience indexes
  server compliance run|verify --config FILE ...
                 Control tests and an access review, written as an evidence bundle
  server keys status|rotate|reencrypt --config FILE
  server keys rewrap --config FILE --to KMS_KEY_REF
                 Show, rotate and retire a tenant's data keys; re-wrap them under a new KEK
  explain file FILE [--repo DIR] [--ref NAME] [--name REPO]
                 Say what an indexed file is and why: classes, rules, policy, findings
  explain edge FROM TO | explain rank QUERY PATH | explain absent PATH [--json]
                 Why an edge exists (rule and evidence), why a search result ranked where it did,
                 why a file is not in an answer
  show FILE [--repo DIR] [--ref NAME] [--name REPO] [--lines A:B]
                 Print an indexed file with secrets redacted and hidden characters shown

Read tools (the same operations as the MCP server; --json for structured output):
  search QUERY [--mode auto|path|literal|regex|symbol|ranked] [-i] [-w] [--path GLOB]...
               [--lang L]... [--exclude CLASS]... [--kind K]... [--limit N] [--detail D]
                 Find code or text; auto routes by the query's shape
  open TARGET [--context N] [--elide]
                 Read a file, path:A-B, a citation or a symbol id, with line numbers
  tree [PATH] [--depth N] [--class C]...
                 List a directory
  outline PATH [--depth N] [--kind K]...
                 A file's symbols, or the top-level symbols of a directory's files
  symbol NAME|ID [--kind K]... [--path GLOB]
                 A symbol's definition, signature and documentation
  history [TARGET] [--mode log|blame|diff|cochange] [--blame] [--since DATE] [--until DATE] [--limit N]
                 Commits that changed a target, blame for a range, symbol changes per commit,
                 or files that change with it
  repo-map [FOCUS] [--budget TOKENS]
                 Projects, entry points and key files with their signatures
  index-status   What the index covers, its freshness and capabilities
  context [TASK] [--class T1-T6] [--seed S]... [--focus PATH]... [--budget TOKENS] [--format F]
                 [--family F] [--snapshot TOKEN] [--manifest] [--native anthropic] [--rules FILE]
                 Budgeted, cited context for a task: seeds (ids, paths, citations, key:NAME,
                 diff:REV, or the task's search matches) and what they connect to
  validate [FILE|-] [--class T1-T6]
                 Check every citation in an answer (stdin by default): commit, path, range,
                 blob and quoted code, and whether a T2-T5 answer is grounded
  references SYMBOL|PATH [--role R]... [--min-tier resolved|candidate] [--group-by file|symbol|project]
                 Every use of a symbol from the code graph, grouped, with each line
  graph SYMBOL|PATH --relation callers|callees|supertypes|subtypes|overrides|implementations|imports|imported_by
                 [--depth N] [--min-tier T]
                 Follow the code graph from a symbol or file
  dependencies [PROJECT|PACKAGE|PATH] [--direction out|in] [--transitive] [--no-external]
                 A project's projects and packages with versions and licences, the projects
                 that use a package, or the files and external modules a path imports
  tests SYMBOL|PATH [--depth N] [--limit N]
                 Tests that exercise a symbol or file, ranked, with how to run them
  impact SYMBOL|PATH [--depth N] [--min-tier candidate|resolved] [--limit N]
                 Tests, owners and dependent code a change may affect
  call TOOL [JSON]
                 Any tool with raw JSON arguments
  tools [--profile core|full|progressive] [--json]
                 The pinned tool definitions, their version and hash
  mcp [--profile core|full|progressive] [--no-daemon] [--write]
                 Serve the tools over MCP on stdio, through the shared daemon (started if needed);
                 --write adds the write profile (workspace, edit, run, check, propose), served here
  write TOOL [JSON] [--repo DIR] | write eval --out DIR
                 Call one write tool; the edit-interface evaluation
  issues [--query Q] [--number N] [--kind K] [--state S]
                 Pull requests and issues synced from the code host, labelled by trust class
  issues sync --from HOST/OWNER/NAME [--repo DIR] [--days N] [--api URL]
                 Sync them into the local index (token from GITHUB_TOKEN or GITLAB_TOKEN)
  mcp --http ADDR [--profile core|full|progressive] [--config FILE] [--serve NAME=PATH]...
                 Serve the tools over MCP Streamable HTTP at /mcp: loopback only, or with --config
                 an OAuth resource server that scopes and audits every call (BP-24)
  Every read tool takes [--repo DIR] [--name REPO] [--ref NAME] [--max-tokens N] [--cursor C]
  [--require-fresh] [--worktree] [--no-daemon] [--json]. They use the daemon when it is running. Exit codes: 0 results, 1 none, 2 invalid parameters,
  3 not found, 4 index unavailable or not fresh, 5 internal error.

  watch [PATH] [--once] [--workspace W]
                 Keep a searchable overlay of the working tree (uncommitted work)
  status [PATH]  Show HEAD, the indexed base, the overlay and snapshots
  queue [PATH] [--base BRANCH] [--remote NAME] [--json]
                 Overlays of the merge queue into BRANCH: refs queue/BRANCH/pr-N and queue/BRANCH
  snapshot [PATH] [-m MESSAGE]
                 Record the working tree as a private commit (refs/cerag/snapshots)
  snapshots [PATH]
                 List snapshots
  restore SNAPSHOT [--repo PATH]
                 Restore the working tree to a snapshot (the current state is snapshotted first)
  daemon start|stop|status [--json]|run|service
                 The per-user daemon: one shared index for every agent, an indexer at background
                 priority that keeps overlays current; `service` prints a launchd or systemd unit
  graph stats|show NAME|path FROM TO|unresolved|cycles [--depth N] [--limit N]
  graph precise --registry FILE [--repo DIR] [--ref REF]
  graph live definition|references|hover|incoming|outgoing FILE LINE COLUMN --server FILE [--repo DIR]
                 Inspect the syntactic graph: counts, one node, a path, unresolved calls, import cycles
  graph infer sarif|sites|calls|taint|flows|show [--repo DIR]
                 Inferred edges: SARIF data flows, model-resolved call sites (applied per language
                 only after precision against SCIP passes), inferred taint for review
  graph communities [--json] | graph export SYMBOL... [--depth N] [--max-nodes N] [--out FILE]
                 Module communities from the graph; a bounded subgraph with node text (cerag-subgraph/1)
  doctor [PATH] [--json]
                 Check permissions, watcher limits, disk space, index health and versions
  update BINARY [--sig FILE] [--allow-downgrade]
                 Install a signed release binary (verified against the pinned release key)
  replay BUNDLE [--repo DIR] [--name REPO] [--json] [--out FILE]
                 Re-run the tool calls recorded in a run bundle against this build and report
                 every result that changed (exit 0 identical, 1 different)
  debug bundle [--out DIR]
                 Write the daemon's recent events, decisions and metrics to a directory
  debug info [--json]
                 Versions and hashes that identify this build in a run bundle
  debug chunks FILE | chunk-stats | header-ablation [--repo DIR]
                 A file's chunks with their situating headers; chunk sizes per language; the
                 header field's effect on ranked search over the repository's history (BP-28)
  debug embed-cache [--repo DIR] [--commits N]
                 Index the last N commits in turn and embed each with the built-in embedder: the
                 embedding cache's hit rate per commit (BP-29)
  background serve|worker CONFIG.json
                 Receive background task commands and execute approved change campaigns
  models bundle DIR --model ID --licence SPDX --dimensions N | models verify DIR
                 Write or check an air-gapped model bundle: safe formats, weights pinned by hash (BP-29)
  context-files [--repo DIR] [--ref REF]
                 Agent context files (AGENTS.md, CLAUDE.md, …) and whether each would load under the
                 policy in $CERAG_HOME/context-files.json; none load by default (SEC-012)
  notes add|review|retire|list|log [--repo DIR]
                 Evidence-linked memory notes: written and reviewed by authorised people, expired
                 when their cited code changes, never copied from repository text (BP-34)
  capture enable --by NAME | disable | status | purge | event --kind open|edit|query [--repo DIR]
                 Opt-in capture of agent tool calls and the files a session opened or edited, kept
                 30 days unless set (BP-33)
  shadow history --repo DIR --out DIR [--prs N] [--profiles B2,B4] [--load THREADS] | shadow replay
                 Shadow replay: CERAG against the files merged pull requests or captured sessions
                 touched, with a grep baseline, citation validity and shadow load (REL-002)
  graph runtime [--ref REF] [--from OLD_REF] [--test ID]
  graph services [--ref REF]
  builds --commit SHA | --run ID [--status STATUS] [--job NAME]
  ci sync --from HOST/OWNER/NAME --commit SHA
  ci ingest --commit SHA --job NAME --status STATUS [--reports DIR]
  codemode generate [--out DIR] | codemode serve --socket PATH [--repo DIR]
  codemode run --socket PATH [--sdk DIR] [--timeout SECS] SCRIPT
                 Write the code-mode Python and TypeScript libraries and skill, serve the read
                 tools to scripts over a local socket, or run a script in the sandbox with only
                 that socket (TOOL-061, SEC-086)
  sandbox run --workspace DIR [--allow DOMAIN,...] [--timeout SECS] [--memory MB] -- COMMAND
  sandbox check | mirror --cache DIR | image build|scan | warm-start --image IMAGE
  verify --patch FILE [--repo DIR] [--base REV] [--kind fix|feature|refactor] [--out DIR]
  verify corpus --out DIR [--reruns N] [--live] | verify deps --package ECO:NAME[@VER] ...
  verify disposition --fingerprint F --as true_positive|false_positive --by NAME
                 Independent verification: fresh checkouts, base-branch configuration, gates
                 G0-G6 and G8, four test runs, tamper detection; SARIF, JUnit, report (BP-38)
  buildenv detect | validate [--offline] [--synthesize] [--snapshot] | status [--repo DIR]
  buildenv faults --out FILE | eval --case NAME:LANGUAGE:KIND:DIR ... --out DIR
                 Build recipes: detect from .cerag.yaml, CI, dev containers and conventions,
                 validate in the sandbox, synthesise with rollback, snapshot, synthetic tasks
                 and the environment-setup evaluation (BP-35)
                 Run a command in the local sandbox: no credentials, writes only to the
                 workspace, network only through the egress proxy's allowlist (BP-36)
  derived generate --repo DIR --model ID --ledger FILE [--cap USD] [--workers N] [--estimate]
                 Cited descriptions and summaries, bottom-up, by a capped model (BP-53)
  derived check --repo DIR       Valid, stale (cited code changed) and broken artefacts
  derived show --repo DIR (--path PATH | --module DIR | --repository)
                 A summary with its citations, trust and model
  eval bakeoff --set DIR --models ID,... --ledger FILE --out DIR [--cap USD] [--estimate]
  eval ablate --repo DIR --queries FILE --model ID --reranker ID --ledger FILE --out DIR
              [--profiles B2,B3,B4,B5] [--cap USD] [--estimate]
                 Embedding-model bake-off and B2-B5 retrieval ablations through OpenRouter, capped
                 by a spend ledger (key: CERAG_KEY_OPENROUTER; BP-31, docs/eval/bp31/)
  debug metrics BUNDLE
                 Merge a bundle's per-process metrics into metrics.json and print a summary
  flags list     List the feature flags known to this build
  --version      Print the version
  --help         Print this help

The index is stored in $CERAG_HOME/index (default ~/.cerag/index).
Set CERAG_RECORD=DIR to record every tool call, decision, span and metric into a run bundle.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    if args == ["__parse-worker"] {
        // Parser worker: stdout carries frames, so nothing else may start (SEC-002).
        return cerag_parse::worker_main();
    }
    if let ["sandbox-launch", rest @ ..] = args.as_slice() {
        // Inside the sandbox: set limits and exec the command, nothing else (BP-36).
        let rest: Vec<String> = rest.iter().map(|s| s.to_string()).collect();
        return ExitCode::from(cerag_sandbox::launch::main(&rest).clamp(0, 255) as u8);
    }
    if args == ["daemon", "__indexer"] {
        // The indexer lowers its priority before any thread starts (BP-12).
        return ExitCode::from(cerag_daemon::indexer::main().clamp(0, 255) as u8);
    }
    cerag_telemetry::recorder::global().set_process_info(debug_cmd::build_info(&args));
    let _telemetry = start_telemetry();
    let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    let span = cerag_telemetry::spans::request(&format!("cli {command}"), None, None);
    let _entered = span.enter();
    let code = run(&args);
    // The flight recorder's metrics for this process (BP-57); a no-op without a run bundle.
    cerag_telemetry::recorder::global().flush_metrics();
    code
}

/// Telemetry from the environment (`CERAG_LOG`, `CERAG_LOG_FILTER`, `OTEL_EXPORTER_OTLP_ENDPOINT`).
/// A misconfiguration never stops the command: it falls back to no export and says why.
fn start_telemetry() -> Option<cerag_telemetry::TelemetryGuard> {
    let mut cfg = cerag_telemetry::TelemetryConfig::from_env("cerag-cli");
    match cerag_telemetry::init(&cfg) {
        Ok(g) => Some(g),
        Err(e) if cfg.otlp_endpoint.is_some() => {
            eprintln!("cerag: {e}; continuing without trace export");
            cfg.otlp_endpoint = None;
            cerag_telemetry::init(&cfg).ok()
        }
        Err(_) => None,
    }
}

fn run(args: &[&str]) -> ExitCode {
    match args {
        ["--version"] | ["-V"] => {
            println!("cerag {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        [] | ["--help"] | ["-h"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        ["config", "check", rest @ ..] => config_cmd::check(rest),
        ["config", "schema"] => config_cmd::schema(),
        ["index", rest @ ..] => index_cmd::index(rest),
        ["generations", rest @ ..] => index_cmd::generations(rest),
        ["rollback", rest @ ..] => index_cmd::rollback(rest),
        ["gc", rest @ ..] => index_cmd::gc(rest),
        ["catalog", "backup", rest @ ..] => index_cmd::backup(rest),
        ["catalog", "restore", rest @ ..] => index_cmd::restore(rest),
        ["catalog", "migrate", rest @ ..] => index_cmd::migrate(rest),
        ["rank", rest @ ..] => rank_cmd::run(rest),
        ["hybrid", rest @ ..] => hybrid_cmd::run(rest),
        ["server", "run", rest @ ..] => server_cmd::run(rest),
        ["server", "migrate", rest @ ..] => server_cmd::migrate(rest),
        ["server", "gc", rest @ ..] => server_cmd::gc(rest),
        ["server", "keys", op, rest @ ..] => server_cmd::keys(op, rest),
        ["server", "audit", op, rest @ ..] => server_cmd::audit(op, rest),
        ["server", "admin", rest @ ..] => admin_cmd::admin(rest),
        ["server", "node", rest @ ..] => fleet_cmd::node(rest),
        ["observe", rest @ ..] => observe_cmd::observe(rest),
        ["cost", rest @ ..] => observe_cmd::cost(rest),
        ["server", "fleet", rest @ ..] => fleet_cmd::fleet(rest),
        ["server", "delete", what, rest @ ..] => server_cmd::delete(what, rest),
        ["server", "break-glass", op, rest @ ..] => server_cmd::break_glass(op, rest),
        ["server", "paths", op, rest @ ..] => server_cmd::paths(op, rest),
        ["server", "compliance", op, rest @ ..] => server_cmd::compliance(op, rest),
        ["mcp", "--http", rest @ ..] => tools_cmd::mcp_http(rest),
        ["explain", "file", rest @ ..] => explain_cmd::explain(rest),
        ["explain", op @ ("edge" | "rank" | "absent"), rest @ ..] => tools_cmd::explain(op, rest),
        ["show", rest @ ..] => explain_cmd::show(rest),
        ["search", rest @ ..] => tools_cmd::run("search", rest),
        ["open", rest @ ..] => tools_cmd::run("open", rest),
        ["tree", rest @ ..] => tools_cmd::run("tree", rest),
        ["outline", rest @ ..] => tools_cmd::run("outline", rest),
        ["symbol", rest @ ..] => tools_cmd::run("symbol", rest),
        ["history", rest @ ..] => tools_cmd::run("history", rest),
        ["repo-map", rest @ ..] => tools_cmd::run("repo_map", rest),
        ["context", rest @ ..] => tools_cmd::run("context_pack", rest),
        ["validate", rest @ ..] => tools_cmd::run("validate", rest),
        ["index-status", rest @ ..] => tools_cmd::run("index_status", rest),
        ["builds", rest @ ..] => tools_cmd::run("builds", rest),
        ["ci", rest @ ..] => ci_cmd::run(rest),
        ["issues", "sync", rest @ ..] => issues_cmd::sync(rest),
        ["issues", rest @ ..] => tools_cmd::run("issues", rest),
        ["call", rest @ ..] => tools_cmd::call(rest),
        ["tools", rest @ ..] => tools_cmd::list(rest),
        ["mcp", rest @ ..] => tools_cmd::mcp(rest),
        ["daemon", rest @ ..] => daemon_cmd::daemon(rest),
        ["doctor", rest @ ..] => doctor_cmd::doctor(rest),
        [
            "graph",
            op @ ("stats" | "show" | "path" | "unresolved" | "cycles" | "projects" | "rank-ablation"
            | "accuracy"),
            rest @ ..,
        ] => {
            let mut argv = vec![*op];
            argv.extend_from_slice(rest);
            graph_cmd::graph(&argv)
        }
        ["graph", "runtime", rest @ ..] => runtime_cmd::run(rest, false),
        ["graph", "services", rest @ ..] => runtime_cmd::run(rest, true),
        ["graph", "precise", rest @ ..] => precise_cmd::graph(rest),
        ["graph", "live", rest @ ..] => live_graph::graph(rest),
        ["graph", "infer", rest @ ..] => infer_cmd::infer(rest),
        ["graph", "communities", rest @ ..] => infer_cmd::communities(rest),
        ["graph", "export", rest @ ..] => infer_cmd::export(rest),
        ["__lsp-session"] => live_graph::session(),
        ["graph", rest @ ..] => tools_cmd::run("graph", rest),
        ["references", rest @ ..] => tools_cmd::run("references", rest),
        ["dependencies", rest @ ..] => tools_cmd::run("dependencies", rest),
        ["tests", rest @ ..] => tools_cmd::run("tests", rest),
        ["impact", rest @ ..] => tools_cmd::run("impact", rest),
        ["replay", rest @ ..] => debug_cmd::replay(rest),
        ["debug", "bundle", rest @ ..] => debug_cmd::bundle(rest),
        ["debug", "info", rest @ ..] => debug_cmd::info(rest),
        ["debug", "metrics", rest @ ..] => debug_cmd::metrics(rest),
        ["debug", "embed-cache", rest @ ..] => models_cmd::embed_cache(rest),
        ["models", rest @ ..] => models_cmd::models(rest),
        ["derived", rest @ ..] => derived_cmd::derived(rest),
        ["eval", rest @ ..] => eval_cmd::eval(rest),
        ["codemode", rest @ ..] => codemode_cmd::codemode(rest),
        ["sandbox", rest @ ..] => sandbox_cmd::sandbox(rest),
        ["buildenv", rest @ ..] => buildenv_cmd::buildenv(rest),
        ["verify", rest @ ..] => verify_cmd::verify(rest),
        ["write", rest @ ..] => write_cmd::write(rest),
        ["run", rest @ ..] => run_cmd::command(rest),
        ["background", rest @ ..] => background_cmd::command(rest),
        ["propose", rest @ ..] => propose_cmd::command(rest),
        ["capture", rest @ ..] => shadow_cmd::capture(rest),
        ["notes", rest @ ..] => notes_cmd::notes(rest),
        ["context-files", rest @ ..] => notes_cmd::context_files(rest),
        ["shadow", rest @ ..] => shadow_cmd::shadow(rest),
        [
            "debug",
            op @ ("chunks" | "chunk-stats" | "header-ablation"),
            rest @ ..,
        ] => chunk_cmd::debug(op, rest),
        ["update", rest @ ..] => daemon_cmd::update_cmd(rest),
        ["watch", rest @ ..] => worktree_cmd::watch(rest),
        ["status", rest @ ..] => worktree_cmd::status(rest),
        ["queue", rest @ ..] => worktree_cmd::queue(rest),
        ["snapshot", rest @ ..] => worktree_cmd::snapshot(rest),
        ["snapshots", rest @ ..] => worktree_cmd::snapshots(rest),
        ["restore", rest @ ..] => worktree_cmd::restore(rest),
        ["flags", "list"] => {
            println!(
                "{:<28} {:<6} {:<8} {:<10} {:<6} DESCRIPTION",
                "NAME", "OWNER", "DEFAULT", "SCOPE", "INDEX"
            );
            for f in REGISTRY {
                let scope = match f.scope {
                    FlagScope::Global => "global",
                    FlagScope::Tenant => "tenant",
                    FlagScope::Repository => "repository",
                };
                println!(
                    "{:<28} {:<6} {:<8} {:<10} {:<6} {}",
                    f.name,
                    f.owner,
                    f.default,
                    scope,
                    if f.affects_index { "yes" } else { "no" },
                    f.description
                );
            }
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("cerag: unknown command\n\n{USAGE}");
            ExitCode::from(2)
        }
    }
}
