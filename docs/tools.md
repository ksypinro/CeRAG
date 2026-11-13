# Read tools, the MCP server and the CLI (BP-11)

What every agent sees: eight read-only tools behind one result envelope. They are served over MCP and
from the shell with the same operations and schemas.

| Crate | Role |
|---|---|
| `cerag-tools` | Tools, envelope, scope and freshness, router v0, cursors, the pinned manifest |
| `cerag-api` | The operation API both transports use: profiles, structured and text output, exit codes, spans |
| `cerag-mcp` | MCP server on the official Rust SDK ([ADR 0015](adr/0015-mcp-sdk.md)), revisions 2026-07-28 and 2025-11-25 ([ADR 0010](adr/0010-mcp-revision.md)) |
| `cerag-cli` | `cerag search`, `open`, `tree`, `outline`, `symbol`, `history`, `repo-map`, `index-status`, `call`, `tools`, `mcp` |

## Tools

| Tool | Core | Purpose | Key arguments |
|---|---|---|---|
| `repo_map` | ● | Projects, languages, entry points, key files with signatures, fitted to a budget | `focus`, `budget_tokens` |
| `tree` | ● | List a directory with classes, sizes and file counts | `path`, `depth`, `include_classes` |
| `search` | ● | Find code or text; `auto` routes by the query's shape | `query`, `mode`, `paths`, `languages`, `exclude`, `kinds`, `ignore_case`, `limit`, `detail` |
| `outline` | ● | Symbols of a file, or top-level symbols of a directory | `path`, `depth`, `kinds`, `detail` |
| `open` | ● | Line-numbered content of a path, range, citation or symbol id | `target`, `context_lines`, `elide`, `detail` |
| `symbol` | ● | A symbol's definition, signature and documentation, by id or name | `symbol`, `name`, `kinds`, `path`, `limit` |
| `history` | ● | Commits that changed a target (`log`, following renames), or `blame` | `target`, `mode`, `since`, `until`, `limit` |
| `index_status` |  | Coverage, freshness, overlay, per-language tier, built layers | `repo` |

All tools also take `ref`, `require_fresh` and `max_tokens`; paginated ones take `cursor`. In local mode
the repository comes from the server's configuration (TOOL-041).

- **Profiles** (TOOL-001, TOOL-047). `core` has seven tools; `references` joins it in BP-15. `full` adds
  `index_status`.
- **Names** are namespaced on the protocol as `cerag_<tool>` (SEC-043). Both forms are accepted.
- **Annotations.** Every tool is read-only, non-destructive, idempotent and closed-world (TOOL-013,
  TOOL-042).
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

Full schema: `docs/tools/envelope.schema.json`. Each tool declares a compact output schema listing the
required envelope fields, which keeps the core profile within its token budget.

**Data blocks** (TOOL-008, C-02). Repository-derived values appear only in `results` and `near`. Each
item carries a trust class and a typed `data` payload: `location`, `snippet`, `withheld`, `entry`,
`symbol`, `commit`, `blame`, `project`, `map_file` or `status`.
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
`note:` therefore always comes from CERAG.

**Caps and cursors** (TOOL-004, SEC-014, SEC-054).
- Limits are 4,000 tokens per result by default and 20,000 at most. `repo_map` uses `budget_tokens`,
  up to 8,000.
- Results that do not fit are counted in `omitted`; `next_cursor` continues.
- Cursors are signed with a keyed BLAKE3 MAC (`$CERAG_HOME/keys/cursor.key`, owner-only). They are
  bound to the tool, the other arguments and the generation, and expire after an hour.
- `open` pages by lines, and a directory `outline` by files.

**Token estimates** (TOOL-012). They are deterministic and deliberately high, per declared model family
(`generic`, `claude`, `gpt`, `gemini`). Exact tokenizers arrive with the model gateway (BP-29).

**Determinism** (TOOL-007). The same call against the same generation returns the same bytes; ties break
by path and line. Only `trace_id`, freshness lag and cursor expiry depend on the clock or the caller.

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
| Dense index absent | Modes `semantic` and `hybrid` run BM25F and say semantic retrieval was skipped |
| Search deadline | Partial results with a note |
| Index behind `HEAD` | Lag in the scope header; warning when stale |

## Router v0 (TOOL-050 to TOOL-053)

Deterministic rules choose the paths below. Mode `auto` uses them; any other mode overrides the route.
The route taken is always reported.

| Class | Signals | Paths |
|---|---|---|
| Path | path separators or a known extension, no spaces | path (exact, suffix, name, substring), plus symbol when unsure |
| Identifier | one token or a qualified name (`.`, `::`, `#`, `/`, `->`) | symbol, literal whole-word |
| Literal | quoted text; a stack frame; a format string; an error or log line | literal. Stack frames open at the file and line, matching absolute paths by suffix. Format strings (`%s`, `{}`) become patterns |
| Regex | regular-expression syntax that is not prose | regex |
| Concept | natural language | ranked BM25F, plus symbol for identifier-like words |

When no rule is decisive, several paths run and are fused by reciprocal rank (k = 60), with results at
the same place merged (TOOL-052). None of these paths uses an embedding model (TOOL-051). Change and
architecture questions are treated as Concept until the graph and repository map can serve them.

**Labelled sets.**
- `eval/sets/router-queries.tsv`: 112 queries with their class. The router scores 110/112 (0.982),
  with misroutes `NullPointerException` (literal → identifier) and `#[derive(Debug)]` (literal → regex).
  The set was written alongside the rules, so it is not held out. BP-13 measures misroute cost with
  agents.
- `eval/sets/tool-selection.jsonl`: 36 queries labelled with the right tool, for the tool-selection
  evaluation in BP-13 (TOOL-002, Section 11.8).

## MCP (TOOL-040 to TOOL-047, TOOL-060)

`cerag mcp [--repo DIR] [--profile core|full] [--no-daemon]` serves stdio. Since BP-12 it is a thin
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

Streamable HTTP for server mode comes with BP-22.

## CLI (TOOL-023)

```
cerag search QUERY [--mode auto|path|literal|regex|symbol|ranked] [-i] [-w] [--path GLOB]...
                   [--lang L]... [--exclude CLASS]... [--kind K]... [--limit N] [--detail D]
cerag open TARGET [--context N] [--elide]
cerag tree [PATH] [--depth N] [--class C]...
cerag outline PATH [--depth N] [--kind K]...
cerag symbol NAME|ID [--kind K]... [--path GLOB]
cerag history [TARGET] [--blame] [--since DATE] [--until DATE] [--limit N]
cerag repo-map [FOCUS] [--budget TOKENS]
cerag index-status
cerag call TOOL [JSON]          # raw arguments, exactly as an MCP client sends them
cerag tools [--profile P] [--json]
```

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
| Router accuracy and confusion matrix | `crates/cerag-tools/tests/router_set.rs` |
| Freshness states, `require_fresh`, live-scan fallback | `tools.rs` `freshness_degradation_and_live_scan` |
| MCP conformance, both revisions, over the wire format | `crates/cerag-mcp/tests/conformance.rs` |
| CLI parity, exit codes, `cerag mcp` over stdio | `crates/cerag-cli/tests/tools.rs` |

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

The first run was 8 to 50 times slower: every call decoded the generation's lexical shards from the
segment store. The engine now keeps decoded shards for the four most recent generations; generations are
immutable, so cached shards never go stale.

Literal, regex, `outline` and `repo_map` are slightly over their p50 objectives. Snippet rendering
re-reads each file's record, scan and blob per range, and `outline` decodes the fact segment per call.
These are open items for the M1 gate (BP-13), to be re-measured on an idle machine and the pilot
repositories.
