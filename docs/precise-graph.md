# Precise graph and live navigation (BP-46)

CERAG first publishes a committed generation with syntactic links. A local SCIP run can then attach
an `exact` layer in a successor generation of the same commit. Its manifest, lexical index and
syntactic graph stay available. The precise watermark shows the newest commit with an attached
layer. The run report gives coverage by project.

## Configuring the local indexers

Pass a trusted operator-owned JSON file to `--registry` or `index --precise`. Keep it outside
the indexed checkout and give only its owner write permission. Registry format 1 has one entry per
language group. Use an absolute executable path and pin the complete version printed by its
`--version` command. No tool is installed by CERAG. Grant specific tool files or directories through
`read_allow` and specific directories through `path`. The registry rejects broad grants such as the
filesystem root, the user's home and directories that contain either the home or the repository.

| Registry language | Tool | Pinned rollout version | Arguments |
|---|---|---|---|
| `rust` | rust-analyzer | 1.99.0 | `scip . --output {output}` |
| `python` | scip-python | 0.6.8 | `index --project-name {name} --project-version {version} --output {output}` |
| `js` | scip-typescript | 0.6.2 | `index --infer-tsconfig --output {output}` |

```json
{
  "version": 1,
  "indexers": [
    {
      "language": "rust",
      "executable": "/path/to/rust-analyzer",
      "version": "1.99.0",
      "args": ["scip", ".", "--output", "{output}"]
    }
  ]
}
```

The arguments are passed directly to the executable. Each placeholder replaces a whole argument.
`{version}` is the indexed package version. The registry entry's `version` pins the indexer itself.
The Python and TS/JS indexers need an installed Node runtime.

```sh
cerag buildenv validate --repo DIR --offline --snapshot
cerag index DIR
cerag graph precise --repo DIR --registry FILE
cerag index DIR --precise FILE
```

Use `buildenv validate --project RELATIVE_DIR` for a project below the repository root. It runs its
recipe in that directory inside a scratch clone of the repository. Projects whose recipes install
dependencies need a snapshot. A Cargo workspace uses a validation at the workspace root with a
`cargo test --workspace` recipe that covers all its members. Validation checks the recipe,
environment key and commit ancestry. Projects sharing a directory across language families currently
use the build recipe detected at that root. The recipe's package manager must match the indexer's
language.

The sandbox runs with the network closed and a 4 GiB resident memory budget. The version probe has
10 seconds and the indexer has 600 seconds. The SCIP file is limited to 128 MiB and combined process
output to 8 MiB. The scratch clone and sandbox home are separate from the user checkout. Each
attempt records the project, tool version, cache use and document count. Failures are
`unavailable`, `build_not_validated`, `timeout`, `crash` or `invalid_output`. The CLI prints a
JSON report and appends it to the repository's build environment `precise.jsonl`. Failures leave
the syntactic generation queryable. A partial attachment makes the ready layer and its successful
projects available while the report shows which projects failed.

## Scheduling and ingestion

A project's cache key includes its owned inputs, workspace manifests and lockfiles, dependency
metadata, transitive dependencies' interface digests, its indexer entry, translation version and
validated environment key. The inputs include ancestor `tsconfig*.json`, `jsconfig.json`, Cargo
configuration and Rust toolchain files, and Python's `pyrightconfig.json` and `pyproject.toml`.

CERAG uses the Rust signature shortcut when the outline accounts for the source and covers complete
ordinary function headers. A private body edit in that subset invalidates the owner. A public
signature edit also invalidates reverse dependents. Rust projects with incomplete outlines, long
signatures, `build.rs`, structs, trait implementations, macros or other unsupported items use the
dependency's full input digest. Python and TypeScript/JavaScript also use full input digests, which
cover package re-exports, JS export lists and CommonJS assignments. A Rust workspace runs
rust-analyzer once when any member needs indexing.
SCIP paths are assigned back to their owning projects, and cached members keep their previous
documents. Rust workspace compute therefore scales with the workspace whenever any member misses its
cache. The preparation step still scans ownership and derives keys across the generation.

CERAG checks the SCIP project root, rejects unsafe and duplicate paths, and checks a document's
workspace bytes and any embedded text against its committed Git blob. Scratch checkouts disable
Git's automatic CRLF conversions. When checkout attributes still change a document's line endings,
CERAG warns and skips that document. Generated and dependency documents outside the manifest, withheld
files and files larger than 16 MiB are excluded. The document key includes the blob, path, indexer,
translation version and normalized precise facts. An unchanged blob can
reuse its document when the facts are identical. Path and resolution matter because identical text
can resolve differently in two modules.

Occurrences are converted to blob-byte evidence with the document's position encoding. A
definition or import uses the SCIP role. A call combines a syntactic call site with SCIP's resolved
target, since SCIP has no call role. An implementation relationship produces an implementation or
override edge. The graph projects targets with definitions in the indexed files and omits SCIP local
symbols from graph nodes. When the precise graph or its provenance is unavailable or incompatible,
queries fall back to the syntactic graph.

A query hides a lower-tier edge at a matching exact occurrence by default. Import edges require an
exact import to be hidden. Pass
`show_hidden: true` to `references`, `impact` or the `graph` tool, or `--show-hidden` to the CLI.
The minimum tier remains a separate filter and accepts `exact`. The synthetic fixtures and the
agreement method are in [the BP-46 evidence](eval/bp46/README.md).

## Live worktree navigation

```sh
cerag graph live definition FILE LINE COLUMN --server /path/to/rust-analyzer --repo DIR
cerag graph live references FILE LINE COLUMN --server /path/to/clangd --repo DIR
```

Use zero-based line and UTF-16 column numbers. The same command accepts `hover`, `incoming` and
`outgoing`. Index HEAD first. The command refreshes the overlay and runs against a private copy of
its eligible files. It requires a dirty overlay and returns an `exact` answer for that overlay
generation. It rebases in-workspace locations to repository-relative paths.

A JSON-RPC stdio session starts on demand for each command. It closes after the answer and is
terminated when a request goes more than 12 seconds without its response. The local sandbox
allows 35 seconds for the Rust workspace to load and enforces 60 seconds total and 2 GiB resident memory, including the language server and its
children. One session is allowed per CERAG home. A JSON-RPC message is limited to 1 MiB and the
worktree copy to 128 MiB. Rust proc macros and build scripts are disabled for live requests.

The explicit command supports rust-analyzer and clangd. Automatic routing from the graph tools to a
live session, Python and TS/JS language servers, and the server SCIP stage remain open.
