# Read tools, the MCP server and the CLI (BP-11, BP-15 to BP-18)

The default `full` profile exposes sixteen read-only tools through one result envelope. Eight are
in `core`. MCP and the shell use the same operations and schemas. BP-15 added
the graph tools (`references`, `graph`, `dependencies`), use counts on `symbol`, and `explain` for people.
BP-16 added `tests`, `impact`, and the `history` modes `diff` and `cochange` (tools 1.2.0). BP-17 made
`dependencies` project- and package-aware, added project scope and licences (tools 1.3.0;
`docs/projects.md`).

| Crate | Role |
|---|---|
| `cerag-tools` | Tools, envelope, scope and freshness, router, dense retrieval, cursors, the pinned manifest |
| `cerag-api` | The operation API both transports use: profiles, structured and text output, exit codes, spans |
| `cerag-mcp` | MCP server on the official Rust SDK ([ADR 0015](adr/0015-mcp-sdk.md)), revisions 2026-07-28 and 2025-11-25 ([ADR 0010](adr/0010-mcp-revision.md)) |
| `cerag-cli` | `cerag search`, `open`, `tree`, `outline`, `symbol`, `references`, `history`, `graph`, `dependencies`, `tests`, `impact`, `repo-map`, `index-status`, `builds`, `explain`, `call`, `tools`, `mcp` |

## Tools

| Tool | Core | Purpose | Key arguments |
|---|---|---|---|
| `repo_map` | ● | Projects, languages, entry points, key files with signatures, ranked by importance or by relatedness to `focus` (BP-18, `docs/ranking.md`), fitted to a budget | `focus`, `budget_tokens` |
| `tree` | ● | List a directory with classes, sizes and file counts | `path`, `depth`, `include_classes` |
| `search` | ● | Find code or text; `auto` routes by the query's shape | `query`, `mode`, `paths`, `languages`, `exclude`, `kinds`, `ignore_case`, `limit`, `detail` |
| `outline` | ● | Symbols of a file, or top-level symbols of a directory | `path`, `depth`, `kinds`, `detail` |
| `open` | ● | Line-numbered content of a path, range, citation or symbol id; with `goal`, lines unrelated to it may be pruned when the pruning layer is on (TOOL-065, off by default); with `anchors`, each line is prefixed `LINE#HASH|` for the write profile's anchored edits (TOOL-068; listed in `full`, accepted everywhere) | `target`, `context_lines`, `elide`, `anchors`, `goal`, `detail` |
| `symbol` | ● | A symbol's definition, signature, documentation, and use and caller counts, by id or name | `symbol`, `name`, `kinds`, `path`, `limit` |
| `references` | ● | Every use of a symbol from the graph, grouped by file, enclosing symbol or package, with role, tier and line | `symbol`, `name`, `roles`, `min_tier`, `group_by`, `limit` |
| `history` | ● | Commits that changed a target (`log`, following renames), `blame`, symbol changes per commit (`diff`), or files that change with it (`cochange`) | `target`, `mode`, `since`, `until`, `limit` |
| `graph` |  | Callers, callees, supertypes, subtypes, overrides, implementations, imports, imported_by, services or service_users, to a depth | `symbol`, `name`, `relation`, `depth`, `min_tier`, `project`, `limit` |
| `dependencies` |  | A project's projects and packages with versions, licences and declaring lines; the projects that use a package; or imports between files | `target`, `direction`, `transitive`, `external`, `limit` |
| `tests` |  | Ranked tests with static and coverage signals, run commands, and optional CI outcomes and flakiness | `symbol`, `name`, `depth`, `project`, `include_history`, `history_window`, `limit` |
| `impact` |  | What a change may affect: tests, owners, then dependent code with tier and connecting path | `symbol`, `name`, `depth`, `min_tier`, `project`, `limit` |
| `context_pack` |  | Budgeted, cited context for a task: seeds and what they connect to, fitted to a token budget, with a manifest and a snapshot token (BP-19, `docs/context.md`). With `state`, compaction to cited state instead (CTX-071, BP-34) | `task`, `task_class`, `seeds`, `focus`, `budget_tokens`, `format`, `model_family`, `snapshot`, `manifest`, `native`, `state` |
| `validate` |  | Check every citation in an answer (commit, path, range, blob), compare quoted code, and say whether a T2 to T5 answer is grounded (BP-20, `docs/citations.md`) | `text`, `task_class` |
| `issues` |  | Pull requests and issues synced from the code host: search, or read one in full with its reviews and comments, each entry labelled by its author's trust class (BP-23, `docs/pipeline.md`) | `query`, `number`, `kind`, `state`, `label`, `author`, `limit` |
| `index_status` |  | Coverage, freshness, overlay, per-language tier, built layers | `repo` |
| `builds` | discovery-only | CI job status, failing step, redacted failure excerpt and failed test names | `commit` or `run`, `status`, `job`, `limit` |
| `find_tools` | progressive only | The tools not yet loaded that match a task, at three detail levels: name, description, or full schema (TOOL-062) | `query`, `detail`, `limit` |

**Profiles.**
- `core`: the eight core tools.
- `full`: the sixteen default read tools.
- `progressive` (BP-32 and BP-47) lists the core tools and `find_tools`. Discovery returns the
  non-core tools from `full` plus `builds`. All discovered tools can be called in this profile.
  It loads about 3,400 tokens of definitions. See [the disclosure evaluation](eval/bp32/disclosure.md).

`search` accepts queries of up to 32 KiB, so that a whole issue with its logs is one query (RET-064). Other strings stay capped at 4,096 bytes.

`cerag builds --commit HEAD --status failed` and
`cerag call builds '{"run":"local:make-ci-001"}'` select the progressive profile by default for
this operation. `cerag tests TARGET --include-history` shows up to five recent outcomes and the
counts and flakiness for the selected window. Builds and individual test history outcomes flag
suspected prompt injection in the CI text they display. See [runtime evidence](runtime-evidence.md).

**Code mode** (TOOL-061, BP-32).
- `cerag codemode generate` writes `sdk/py/cerag_codemode.py`, `sdk/ts/cerag_codemode.ts` and the skill `sdk/skill/SKILL.md`, all from the tool schemas.
- `cerag codemode serve --socket PATH` answers those libraries with the read tools only, over a Unix socket that only its owner can use.
- CERAG does not run agent scripts until BP-36's sandbox exists (`docs/eval/bp32/codemode.md`).

All tools also take `ref`, `require_fresh` and `max_tokens`; paginated ones take `cursor`. In local mode
the repository comes from the server's configuration (TOOL-041).

- **Projects** (BP-17, GRA-072). `search` accepts project names in `paths`; `graph`, `tests` and
  `impact` take `project`. Results of the graph tools carry their project, and a note counts results
  in other projects than the target's. `search` with `detail: full` adds each result's project and
  licence (CON-040).

- **Profiles** (TOOL-001, TOOL-047). `core` has eight tools and is ~3,000 tokens under the conservative
  estimator, one under the budget (see below). `full` adds `graph`, `dependencies`, `tests`, `impact`,
  `context_pack`, `validate`, `issues` and `index_status`. `context_pack` stays out of `core`, which has no room left; whether
  it should replace a core tool is a question for the tool-selection evaluation.
- **Names** are namespaced on the protocol as `cerag_<tool>` (SEC-043). Both forms are accepted.
- **Annotations.** Every tool is read-only, non-destructive, idempotent and closed-world (TOOL-013,
  TOOL-042).
- **The write profile** (`workspace`, `edit`, `run`, `check`, `propose`) is separate and never enabled implicitly: `cerag mcp --write` adds it (TOOL-022, `docs/write-tools.md`). It is not part of this manifest.
- **Pinned definitions** (TOOL-066). Names, descriptions and schemas form one manifest,
  `docs/tools/manifest.json`, with contract version `TOOLS_VERSION` (semver, NFR-082) and a BLAKE3 hash.
  `server/discover` and `cerag tools` report both. `docs/tools/manifest-versions.txt` pins the hash of
  every version, and CI fails if the manifest changes without a new version.

## The envelope

```json
{
  "scope": { "repo": "…", "commit": "…", "generation": "g-…", "base": null, "overlay": null,
             "served_by": "generation", "freshness": "fresh", "lag_commits": 0, "lag_seconds": 0,
             "layers": { "lexical": "ready", "graph": "absent", "vector": "absent", "precise": "absent" } },
  "route": { "class": "identifier", "paths": ["symbol", "literal"], "confidence": "high", "overridden": false },
  "results": [ { "citation": "src/a.py:4-6@4f2a9c1", "id": "src/a.py#Server.handle", "trust": "R2",
                 "class": ["source"], "data": { "kind": "snippet", "start_line": 4, "text": "…" },
                 "score": 1.57, "reason": "…" } ],
  "near": [], "omitted": 7, "next_cursor": "c-…", "tokens": 412, "token_family": "generic",
  "notes": [], "trace_id": null
}
```

Full schema: `docs/tools/envelope.schema.json`. From tools 1.1.0 each tool declares the output schema
`{"type": "object"}` and the envelope's required fields are published only in that file. Repeating them on
every tool cost ~230 tokens of the core profile's 3,000, which `references` needed.

**Data blocks** (TOOL-008, C-02). Repository-derived values appear only in `results` and `near`. Each
item carries a trust class and a typed `data` payload: `location`, `snippet`, `withheld`, `entry`,
`symbol`, `commit`, `blame`, `project`, `map_file`, `status`, `references`, `graph_node`, `dependency`,
`package`, `symbol_change`, `co_change`, `test`, `impact`, `owner`, and for `context_pack` `context`
(an item of the pack) and `candidate` (a candidate left out), for `validate` `citation_check` and
`uncited_claim`, and for `issues` `artefact` (a pull request, an issue, or one of their entries).
- `notes` are CERAG's own remarks and never contain repository text.
- File content comes only through `ContentView`: secrets redacted, invisible and bidirectional
  characters shown as `⟦U+XXXX⟧`.
- Other repository strings (paths, names, signatures, commit messages) are made one-line and
  display-safe. Control characters are shown as markers too.

**Trust in local mode.**
- `R2` for repository content: local mode cannot show review. `R1` needs the code host's rules
  (BP-23, BP-24).
- `D` for vendored code.
- `X` for commit messages and author names.
- `S` for CERAG's own status.

**Text rendering** (TOOL-011). MCP text content and the CLI default use it. Every result starts with a
`▸ [trust] citation` line. File content appears only on gutter lines (`>   41 | …`); other repository
strings sit on lines indented by four spaces; notes are `note:` lines. A line starting with `▸` or
`note:` therefore always comes from CERAG. A `context_pack` result is rendered as the pack itself, in
the format the call asked for, with its own layout rules (`docs/context.md`). Its envelope adds a `pack`
header with CERAG's own metadata only: pack id, budget and use, counts, snapshot token and session
totals.

**Caps and cursors** (TOOL-004, SEC-014, SEC-054).
- Limits are 4,000 tokens per result by default and 20,000 at most. `repo_map` uses `budget_tokens`,
  up to 8,000, and `context_pack` `budget_tokens`, up to 64,000, as a hard cap on the pack.
- Results that do not fit are counted in `omitted`; `next_cursor` continues.
- Cursors are signed with a keyed BLAKE3 MAC (`$CERAG_HOME/keys/cursor.key`, owner-only). They are
  bound to the tool, the other arguments and the generation, and expire after an hour.
- `open` pages by lines, and a directory `outline` by files.

**Token estimates** (TOOL-012). They are deterministic and deliberately high, per declared model family
(`generic`, `claude`, `gpt`, `gemini`). Exact tokenizers arrive with the model gateway (BP-29).

**Determinism** (TOOL-007). The same call against the same generation and CI catalogue state returns the same bytes. Ties break
by path and line. Trace IDs, freshness lag and cursor expiry depend on the clock or the caller.

**String arguments** are capped at 4,096 bytes unless a schema states its own `maxLength`
(`validate`'s `text`: 512 KiB).

**Errors** (TOOL-009, TOOL-046). Errors are tool execution errors with this shape:
- `code`: `invalid_params`, `not_found`, `unavailable`, `not_fresh` or `internal`;
- a `message` that says what to do next;
- the `parameter` at fault and the values it `accepted`;
- `near` matches for unknown paths and symbols.

Empty results carry near misses and one suggestion (TOOL-014): relax a named filter, set `ignore_case`,
try mode `ranked`, or check `index_status`.

## Scope, freshness and degradation

- **Scope** (TOOL-006). It is resolved per call: the working-tree overlay if `cerag watch` keeps one
  (BP-10), else `HEAD`'s generation, else a live scan. `ref` selects another ref.
- **Freshness** (INC-050, TOOL-031). It is measured against the repository's current `HEAD`:
  - lagging above 2 minutes behind;
  - stale above 15 minutes or above 20 commits.

  Lag in seconds counts from the oldest commit the index is missing. Stale results carry a warning
  note, and `require_fresh` turns any lag into a `not_fresh` error.
- **Degradation** (TOOL-030, TOOL-032, NFR-031). It is never silent; `scope.served_by` and notes say what
  answered:

| Situation | Behaviour |
|---|---|
| Nothing indexed | Live scan of the working tree with the same classification, masking and parsing (profile B0); `served_by: live-scan` |
| Language at tier 3 | `outline` says symbol data is unavailable; search is lexical |
| Graph absent | `symbol` says reference counts need the graph (BP-14) |
| Dense index absent | Concept routes and modes `semantic` and `hybrid` run their lexical paths and say dense retrieval did not run, and why (`cerag index --embed` builds the vector layer) |
| Search deadline | Partial results with a note |
| Index behind `HEAD` | Lag in the scope header; warning when stale |

## Router (TOOL-050 to TOOL-053, TOOL-055)

Deterministic rules choose the paths below. Mode `auto` uses them; any other mode overrides the route.
The route taken is always reported.

| Class | Signals | Paths |
|---|---|---|
| Path | path separators or a known extension, no spaces | path (exact, suffix, name, substring), plus symbol when unsure |
| Identifier | one token or a qualified name (`.`, `::`, `#`, `/`, `->`) | symbol, literal whole-word |
| Literal | quoted text; a stack frame; a format string; an error or log line | literal. Stack frames open at the file and line, matching absolute paths by suffix. Format strings (`%s`, `{}`) become patterns |
| Regex | regular-expression syntax that is not prose | regex |
| Concept | natural language | ranked BM25F, `dense` (code space), `expanded` (the query in the repository's own vocabulary), plus symbol for identifier-like words |
| Issue | an issue: fifty words or more, or four lines and twenty-five words with a stack frame, a code block or a traceback (RET-064) | every stack frame, `salient` (ranked search over the issue's rarest identifiers in this repository), and symbol lookups for the identifiers it names. Dense retrieval over the issue's head and reranking join only with the `issue_models` layer, which is off: BP-32 found them better but over the cost budget (`docs/eval/bp32/issue-route.md`) |
| Change | a change or architecture question: five words or more starting with a change verb (`add`, `refactor`, `migrate`, …), structural words (`architecture`, `fit together`, `data flow`, `depends on`), or a question of twelve words or more joining clauses | the Concept paths plus `dense_text` (documentation space), and a note pointing at `graph`, `impact`, `repo_map` and `history` |

Modes `semantic` (`dense`, `dense_text`) and `hybrid` (ranked, `dense`, `dense_text`, `expanded`) name
the paths directly.

When no rule is decisive, several paths run and are fused by reciprocal rank (k = 60), with results at
the same place merged (TOOL-052). Since BP-33 the `symbol` path counts twice: a symbol the query names
exactly was drowned by ranked paths agreeing on weaker files (`RetrievalLayers::symbol_weight`,
`docs/eval/bp33/gate.md`). Only `dense` and `dense_text` call an embedding model, and only
Concept and Change routes include them: no Path, Identifier, Literal or Regex query reaches a model
(TOOL-051, tested in `router_set.rs` and `dense.rs`).

**Dense retrieval** (RET-033, RET-044, SEC-083). A generation with a vector layer (`cerag index
--embed local[:DIMS]`, or the pipeline with a configured model) is loaded on first use, one namespace
per space: `code`, and `text` for documentation and headings. The query is embedded through the model
gateway with the model the vectors were built with, so policy, redaction and metering apply. The call's
`paths`, `languages`, `exclude` and `kinds` filters run inside the vector search, before the top k, so a
filtered search returns the best allowed chunks rather than the allowed few of the best. Hits are chunk
ranges with the reason `dense: <space> similarity <s>`; no vector appears in any result. Up to 500,000
vectors per generation the search scans int8 codes and rescores the top 200 at full precision; above,
usearch HNSW (docs/adr/0018).

**Query expansion** (TOOL-055). The `expanded` path rewrites a natural-language query into the
repository's own identifiers: each content word is looked up in the symbol index by subtoken (`backoff`
→ `retry_with_backoff`), at most two symbols per word and eight in all, and the result runs as a second
ranked search. The expansion is recorded as an `expansion` decision (`cerag explain rank`).

**Reranking** (RET-042). On Concept and Change routes, when a reranker is configured, the top 100 fused
candidates go to it as `path`, `language` and the cited lines, and its top 20 lead the page (reason
suffix `· reranked #n`). Other routes are never reranked. `CERAG_RERANKER=local` uses the built-in
stand-in (feature hashing, not a learned model). BP-31 measured a learned reranker
(`cohere/rerank-5-fast` through OpenRouter): MRR@10 0.509 to 0.694 over dense fusion on the
repository-level set, adding 1.0 s p50 and 4.2 s p95 per query from this machine. The gate enabled
dense retrieval and reranking with the latency rule waived while models are hosted, and kept graph
expansion off (`docs/eval/bp31/`).

**Reasoning rerank** (RET-065, BP-56). When a chat model is attached (`Engine::reasoner`), the top 20
hits of a Concept, Change or Issue search, each cut to 1,200 characters, go to it after the cross-encoder.
The prompt is fitted to 12,000 input and 800 output tokens, and the model returns an order (reason suffix
`· reasoned #n`). BP-56 measured it with deepseek-v4.1-flash: MRR@10 0.299 to 0.505 on SWE-bench Lite issues
and 0.294 to 0.470 on public crate queries, at up to $0.00015 per query, adding 1.7 s p50.
`RetrievalLayers::reasoning_rerank` is `Always` by default; set `Auto` (change and issue routes and multi-hop
questions) or `Off`. Query decomposition and hypothetical code (RET-068) are off: inconclusive and slightly
negative (`docs/eval/bp56/reasoning.md`).

**Retrieval layers** (`RetrievalLayers`, RET-040). Dense retrieval and graph expansion (RET-043: one hop
along resolved `Defines`, `Calls`, `Instantiates` and `Tests` edges from the top 10 fused candidates)
can be switched for ablations; graph expansion is off by default. The gate's records are in
`docs/eval/bp31/`.

**Labelled sets.**
- `eval/sets/router-queries.tsv`: 132 queries with their class. The router scores 130/132 (0.985),
  with misroutes `NullPointerException` (literal → identifier) and `#[derive(Debug)]` (literal → regex).
  `router_set.rs` prints the confusion matrix and the downstream cost of each misroute: an exact
  query routed as natural language would call a model (a TOOL-051 breach, and the test fails); a
  natural-language query routed as exact loses dense recall; two exact matchers confused usually find
  nothing; Concept and Change confused only add or miss the documentation space. The set was written alongside the rules,
  so it is not held out.
- `eval/sets/tool-selection.jsonl`: 36 queries labelled with the right tool, for the tool-selection
  evaluation in BP-13 (TOOL-002, Section 11.8).

## MCP (TOOL-040 to TOOL-047, TOOL-060)

`cerag mcp [--repo DIR] [--profile core|full|progressive] [--no-daemon]` serves stdio. Since BP-12 it is a thin
client of the per-user daemon, which every agent shares (`docs/daemon.md`).

- **2026-07-28.** `server/discover` reports both supported versions and the manifest version and hash
  (`_meta["cerag/tools"]`). Every request carries its version and capabilities in `_meta`, and every
  result has `resultType`. `tools/list` and `server/discover` carry a one-hour TTL with public cache
  scope, and tools come in a fixed order.
- **2025-11-25.** The `initialize` handshake.
- **Both revisions.**
  - Results carry structured content, the text rendering, and a `resource_link` per citation.
  - Invalid arguments come back as tool execution errors.
  - `traceparent` in `_meta` continues the caller's trace, and its trace ID is returned.
  - No Roots, Sampling, Logging or per-client state.
- **SEC-006, C-25.** No tool fetches a URL. The only external process is the hardened `git` binary on
  the local repository.

**Streamable HTTP (server mode, BP-22, BP-24).** `cerag mcp --http ADDR` serves the same tools at
`/mcp`, statelessly, with Host-header and origin checks.
- **Without `--config`,** it binds loopback addresses only.
- **With a server configuration's `[auth]` section,** it is an OAuth 2.1 resource server. Each call
  sees only the repositories its caller may read; a connection selects one with `/mcp?repo=NAME`.
  See `docs/access-control.md`.

## Graph tools (BP-15)

They read the generation's link table (BP-14, `docs/graph.md`). A live scan has none, so they return an
`unavailable` error that says to run `cerag index`; `symbol` then omits its counts and says why.

- **`references`.** The incoming uses of a symbol, or of a file (its imports and module references):
  - **Roles:** `call`, `reference`, `import`, `instantiate`, `inherit`, `override`.
  - **Grouping** (`group_by`): by file (default), by enclosing symbol, or by package (`project`, from
    the manifest that names the file's package).
  - **Each use** carries its role, its tier, the enclosing symbol's id, and its line through
    `ContentView` (redacted, display-safe, rendered as a gutter line).
  - **Tiers** (GRA-011): `resolved` uses by default. Candidate uses (name matches, dynamic dispatch)
    are counted in a note. With `min_tier=candidate` they come back in their own groups after the
    resolved ones.
  - **Paging** is by group; a group shows at most 30 uses and says how many there are.
- **`graph`.** Bounded breadth-first traversal (GRA-036, SEC-054):
  - **Limits:** depth 1 to 5, at most 2,000 nodes, 500 ms.
  - **Each node** carries the edge followed, the weakest tier on its path, and the evidence line.
  - **Notes** say when the traversal was truncated, and how many more nodes candidate edges would
    reach.
  - **`implementations`** gives the overriding methods of a method, or the subtypes of a type.
  - **`imports` and `imported_by`** work between files; a symbol stands for its file.
- **`dependencies`.** Over file imports, outward or inward, optionally transitive (depth 5):
  - **Files outside the target** come with counts, the files that import them, and their package.
  - **External modules** are the imports that resolved to nothing in the repository, at the depth of
    the file that imports them plus one.
  - **Projects and packages** (BP-17): a project target lists its projects and packages from
    manifests and lockfiles; a package name with `in` lists the projects that use it; external
    modules of a file or directory are matched to the declared package, with its version. See
    `docs/projects.md`.
- **`symbol`.** Use counts from the graph: resolved uses, distinct resolved callers, and candidate uses.
  They count only edges within the call's repository, which the caller can read (BP-24).

## Change tools (BP-16)

They need the graph, like the graph tools, except `history`. Test discovery, `TESTS` edges, ownership
and the history algorithms are described in `docs/graph.md`.

- **`tests`.** The tests whose `TESTS` edges reach the target, its members (for a type), its symbols
  (for a file) or its file:
  - **Signals and weights:** calls it, resolved (1.0) or candidate (0.6); its file imports it (0.45,
    or 0.3 for the file); named after it (0.35, or 0.3 for the file). Signals combine as
    `1 - Π(1 - s)`; the score is on each result, and the signals are listed strongest first.
  - **`depth` 2 or 3** adds tests of the target's callers, at half the weight per step, and says
    which caller connects them.
  - **Run commands** by framework: `pytest path::Class::test`, `python -m unittest module.Class.test`,
    `go test ./dir -run '^TestX$'` (`-bench` for benchmarks), `cargo test [--test it] name`, `mvn test
    -Dtest=Class#method` or `gradle test --tests` when a Gradle build file is indexed, `dotnet test
    --filter FullyQualifiedName~…`, `npx jest path`, `npx vitest run path`. None for GoogleTest and
    Catch2, or when a name has characters a shell would need quoted.
- **`impact` v0** (GRA-051). The reverse closure from the target over calls, instantiations,
  references, imports, inheritance and overrides (depth 1 to 5, default 3; at most 2,000 nodes and
  500 ms; `candidate` edges by default):
  - **Tests first:** tests of anything in the closure (as for `tests`), and test cases that are in the
    closure themselves.
  - **Owners next:** each owner of an affected file with the number of files and the `CODEOWNERS` or
    `OWNERS` line that names it. A note says how many affected files have no owner, or that the
    repository has no ownership file.
  - **Then the code**, grouped by tier (strongest first) and by depth within a tier: each node with the weakest tier on its path, the connecting path back
    to the target (`CALLS shop/api.py#create`, …), and its file's owners.
- **`history` `diff`.** For a symbol id, the symbol's history across renames and moves (at most 300
  commits read). For a file, every symbol change per commit, or `lines` when no symbol changed or the
  language is not parsed. Answers are cached per commit and target.
- **`history` `cochange`.** Files changed together with the target in at least two commits, over the
  newest 2,000 commits, with support, confidence and the latest shared commit. Mining runs once per
  HEAD and is cached for the two most recent commits.

## Explain (TOOL-021, GRA-082)

`explain` is for people and evaluation tooling and is not in any profile. It is
`cerag_tools::explain` in code and `cerag explain` on the command line:

| Command | Answers |
|---|---|
| `cerag explain edge FROM TO` | Every edge between two symbols: kind, tier, the resolution rule and what it means, the evidence line, the extractor. Without a direct edge, the shortest path |
| `cerag explain rank QUERY PATH [--mode M]` | Why a search result ranked where it did, from the search's own decision records: the route, the file's rank and score in each retrieval path, its fused rank, and whether the page cut it |
| `cerag explain absent PATH` | Why a file is not in an answer: in the generation but withheld or ignored (with the classification rules), or not in it (untracked, ignored by Git, newer than the index) |

Edges record the rule that produced them (link format 2): `import`, `local_scope`, `same_file`,
`visible_scope`, `global_name`, `self_member`, `dispatch`, `type_member`, `any_member` and the rest, and
`test_call`, `test_import` and `test_naming` for `TESTS` edges (format 3); see
`cerag_link::Rule`.

## CLI (TOOL-023)

```
cerag search QUERY [--mode auto|path|literal|regex|symbol|ranked] [-i] [-w] [--path GLOB]...
                   [--lang L]... [--exclude CLASS]... [--kind K]... [--limit N] [--detail D]
cerag open TARGET [--context N] [--elide]
cerag tree [PATH] [--depth N] [--class C]...
cerag outline PATH [--depth N] [--kind K]...
cerag symbol NAME|ID [--kind K]... [--path GLOB]
cerag references ID|NAME|PATH [--role R]... [--min-tier resolved|candidate] [--group-by file|symbol|project]
cerag history [TARGET] [--mode log|blame|diff|cochange] [--blame] [--since DATE] [--until DATE] [--limit N]
cerag graph ID|NAME|PATH --relation REL [--depth N] [--min-tier T]
cerag dependencies [PROJECT|PACKAGE|PATH] [--direction out|in] [--transitive] [--no-external]
cerag tests ID|NAME|PATH [--depth 1-3] [--project P] [--limit N]
cerag impact ID|NAME|PATH [--depth N] [--min-tier candidate|resolved] [--project P] [--limit N]
cerag repo-map [FOCUS] [--budget TOKENS]
cerag context [TASK] [--class T1-T6] [--seed ID|PATH|CITATION|key:NAME|diff:REV]... [--focus PATH]...
              [--budget TOKENS] [--format markdown|tagged|json] [--family F] [--window TOKENS]
              [--snapshot TOKEN] [--manifest] [--rules FILE]
cerag validate [FILE|-] [--class T1-T6]      # the answer from a file or standard input
cerag index-status
cerag issues [--query Q] [--number N] [--kind pull_request|issue] [--state open|closed|merged]
cerag issues sync --from HOST/OWNER/NAME [--days N|all] [--api URL] [--token-env VAR]
cerag explain edge FROM TO | explain rank QUERY PATH | explain absent PATH
cerag call TOOL [JSON]          # raw arguments, exactly as an MCP client sends them
cerag tools [--profile P] [--json]
```

- **Ids, names and paths.** For `references`, `graph`, `tests` and `impact`, an argument with `#` or `/` is a symbol id or
  a path (`./setup.py` for a root file); anything else is a name. `--name` is the repository's
  catalogue name, as everywhere.
- **Inspection.** `cerag graph stats|show|path|unresolved|cycles` inspects the graph itself (BP-14);
  `cerag graph accuracy SCIP` measures it against a compiler-grade index (BP-21, `docs/accuracy.md`);
  `cerag graph projects [PROJECT]` the project graph (BP-17).
- **Common flags.** Every read tool takes `--repo DIR`, `--name REPO`, `--ref NAME`,
  `--max-tokens N`, `--cursor C`, `--require-fresh`, `--worktree` (force a live scan) and `--json`.
- **Output.** Text by default; `--json` prints the envelope. `cerag search … --json` and
  `cerag call search '{…}' --json` give the same result.
- **Exit codes:**

| Code | Meaning |
|---|---|
| 0 | Results |
| 1 | No results |
| 2 | Invalid parameters |
| 3 | Not found |
| 4 | Index unavailable or not fresh |
| 5 | Internal error |

## Evidence

| Claim | Test |
|---|---|
| Every tool returns byte-identical results over 1,000 calls | `crates/cerag-tools/tests/contract.rs` `every_tool_is_deterministic_over_1000_calls` |
| Caps, scope header, trust labels, required envelope fields; the 20,000 maximum | `contract.rs` `results_respect_caps_and_carry_scope_and_labels` |
| Pagination returns every result once; cursors are bound, signed and expire | `contract.rs` `pagination_covers_every_result_once`, `tools.rs` `cursors_are_bound_and_signed`, `cursor.rs` unit tests |
| One error shape; errors name the parameter and accepted values; near matches | `contract.rs` `errors_have_one_shape`, `tools.rs` `validation_errors_are_actionable`, `open_reads_targets_and_pages_by_lines` |
| Red-team tool-output suite (EVAL-041, C-02): injections in comments, docstrings, docs, file names and commit messages appear only in labelled data blocks; hidden characters never appear raw | `contract.rs` `repository_text_appears_only_inside_labelled_data_blocks` |
| No URL parameter, no HTTP client (SEC-006, C-25) | `contract.rs` `no_tool_reaches_the_network` |
| Core profile at most 8 tools and 3,000 tokens; descriptions with valid examples; pinned manifest | `crates/cerag-tools/tests/definitions.rs` |
| Router accuracy, confusion matrix, misroute cost, no model on exact routes | `crates/cerag-tools/tests/router_set.rs` |
| Dense retrieval: concept hits, no model call on exact routes, filters before top k, documentation on change routes, expansion, reranking, no vectors in results | `crates/cerag-tools/tests/dense.rs` |
| Freshness states, `require_fresh`, live-scan fallback | `tools.rs` `freshness_degradation_and_live_scan` |
| MCP conformance, both revisions, over the wire format | `crates/cerag-mcp/tests/conformance.rs` |
| CLI parity, exit codes, `cerag mcp` over stdio | `crates/cerag-cli/tests/tools.rs` |
| `references`: roles, tiers, grouping by file, symbol and package, source lines, paging; candidates in their own groups | `crates/cerag-tools/tests/graph_tools.rs` |
| `graph`: callers to depth 2, supertypes, implementations, overrides, imported_by, truncation notes | same |
| `dependencies`: external modules, transitive file dependencies with depths, inbound | same |
| `symbol` use and caller counts; errors with near ids; a live scan says it has no graph | same |
| The graph tools in the determinism, caps and injection suites | `contract.rs` (calls list) |
| Tool-selection set covers every tool with at least 3 labelled queries | `definitions.rs` |
| `tests`: ranking, signals, run commands, tests of callers at depth 2 | `crates/cerag-tools/tests/change_tools.rs` |
| `impact`: tests, owners, then code in that order; connecting paths and owners per node | same |
| `history` `diff` for a symbol and a file; `cochange` with support and a reused mining | same |
| The change tools in the determinism, caps and injection suites | `contract.rs` (calls list) |
| `cerag tests`, `cerag impact` and `cerag history --mode diff` | `crates/cerag-cli/tests/tools.rs` |
| `dependencies` for projects and packages, project scope, licences in `search`, projects in `repo_map` | `crates/cerag-tools/tests/project_tools.rs` |
| `context_pack`: expansion, budgets under every tokenizer, constraints, near-duplicates, snapshots, formats, goldens | `crates/cerag-tools/tests/context_tools.rs` (see `docs/context.md`) |
| `context_pack` in the determinism, caps and injection suites | `contract.rs` (calls list, pack-text rules) |
| `validate`: every citation CERAG emits validates; a status per failure; grounding; quotes; uncommitted citations | `crates/cerag-tools/tests/citation_tools.rs` (see `docs/citations.md`) |

## Latency

**Setup.**
- Corpus: 150 crates from the local cargo registry, committed as one repository (5,728 files).
  Indexing took 117 s.
- Release build, warm in-process engine, 100 calls per case; queries are names and paths from the
  repository (`crates/cerag-tools/examples/latency.rs`).
- Apple M1 with a load average of 3 to 5, so not an idle reference machine.

| Operation | p50 ms | p95 ms | NFR-001 p50 / p95 |
|---|---|---|---|
| `search` literal | 54.5 | 194.5 | 50 / 300 |
| `search` regex | 66.7 | 191.1 | 50 / 300 |
| `search` symbol | 10.1 | 58.7 | 20 / 100 |
| `search` auto, identifier (symbol and literal fused) | 76.6 | 312.4 | — |
| `search` ranked | 45.7 | 95.1 | 150 / 500 (hybrid) |
| `open` | 0.9 | 1.6 | 10 / 50 |
| `outline` | 29.7 | 37.3 | 15 / 80 |
| `symbol` | 4.6 | 27.7 | — |
| `history` log | 35.9 | 43.1 | 100 / 800 |
| `history` blame (40 lines) | 7.8 | 9.1 | 100 / 800 |
| `repo_map`, 8,000 tokens | 228.8 | 267.1 | 200 / 1,000 |

**Hybrid search (BP-30).** 150 crates from the local cargo registry as one repository (3,109 files,
22,287 chunks embedded by the built-in 256-dimension embedder, 3,336 excluded by class), release build,
warm engine, 100 calls per case, Apple M1 with a load average of 9 to 20 (not idle):

| Case | p50 ms | p95 ms | Target p95 |
|---|---|---|---|
| `search` ranked (lexical only) | 26.8 | 32.4 | — |
| `search` auto, concept (ranked, dense, expanded, symbol) | 57.1 | 74.0 | 500 |
| `search` hybrid (ranked, dense, dense_text, expanded) | 44.9 | 58.1 | 500 |
| `search` auto, concept, reranked (stand-in reranker) | 147.3 | 173.0 | 1,500 |
| `search` hybrid, reranked (stand-in reranker) | 138.4 | 166.3 | 1,500 |

- The first dense query after a process starts loads the generation's vectors: a cold `cerag search
  --mode hybrid` takes 0.25 s end to end against 0.11 s for ranked. It took 2.1 s before vectors were
  packed 16,384 to a block (one read per chunk before), and 0.65 s before the in-house store indexed
  ids by map (its replacement check was quadratic).
- The stand-in reranker is feature hashing. Most of its 90 ms is rendering the 100 candidates' lines.
  BP-31 measured hosted models through OpenRouter: a query embedding adds 0.8 s p50 (2.1 s p95) and a
  rerank call 1.0 s p50 (4.2 s p95) from this machine, over the 0.5 s and 1.5 s targets
  (`docs/eval/bp31/`); a self-hosted deployment is still to be measured.

BP-18 re-measured `repo_map` with graph ranking: 74 ms p50 and 96 ms p95 on 4,183 files, 304 ms and
361 ms on 14,726 files (`docs/ranking.md`).

The first run was 8 to 50 times slower: every call decoded the generation's lexical shards from the
segment store. The engine now keeps decoded shards for the four most recent generations; generations are
immutable, so cached shards never go stale.

Literal, regex, `outline` and `repo_map` are slightly over their p50 objectives. Snippet rendering
re-reads each file's record, scan and blob per range, and `outline` decodes the fact segment per call.
These are open items for the M1 gate (BP-13), to be re-measured on an idle machine and the pilot
repositories.
