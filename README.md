# CeRAG

**Codebase Engineering RAG: repository-scale code retrieval and safe, verified code changes for any coding agent.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.99](https://img.shields.io/badge/rust-1.99-orange.svg)](rust-toolchain.toml)
[![MCP](https://img.shields.io/badge/protocol-MCP-6f42c1.svg)](docs/tools.md)
[![Status: pre-release](https://img.shields.io/badge/status-pre--release-yellow.svg)](#project-status)
[![Architecture: interactive explorer](https://img.shields.io/badge/architecture-interactive%20explorer-684551.svg)](https://ksypinro.github.io/CeRAG/architecture/explorer.html)

<p align="center">
  <a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html">
    <img src="docs/architecture/gifs/architecture.gif" alt="Animated CeRAG architecture map. Five layers, from entry points through coordination, index and query, and changes and verification, down to state. Five runtime flows play through them step by step: indexing a repository, hosted webhook ingest, answering an agent request, managing a change and federated fleet search.">
  </a>
</p>

<p align="center">
  <b><a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html">Open the interactive architecture explorer</a></b><br>
  <sub>Select any component to see its code flow, diagrams, crates and source files. All 119 design diagrams are animated.</sub>
</p>

CeRAG indexes a Git repository and serves it to coding agents through the [Model Context Protocol](https://modelcontextprotocol.io) (MCP) and a command-line interface. Agents get fast, cited answers about code (search, symbols, references, call graphs, history, tests, impact) instead of reading files one by one with a shell. A sandboxed change pipeline can also propose edits, verify them and open them for review.

It ships as a single binary, `cerag`, runs fully offline in local mode, and scales to a multi-tenant server mode.

---

## Contents

- [Features](#features)
- [Project status](#project-status)
- [Quick start](#quick-start)
- [Usage](#usage)
- [How it works](#how-it-works)
- [Repository layout](#repository-layout)
- [Documentation](#documentation)
- [Development](#development)
- [Contributing](#contributing)
- [Security](#security)
- [License](#license)

## Features

- **Read tools for agents.** Sixteen read-only tools (`search`, `open`, `tree`, `outline`, `symbol`, `references`, `history`, `graph`, `dependencies`, `tests`, `impact`, `repo_map`, `context_pack`, `validate`, `issues`, `index_status`), with `core`, `full` and `progressive` profiles. See [docs/tools.md](docs/tools.md).
- **Hybrid retrieval.** Lexical, symbol, regex and optional dense retrieval, fused and ranked, with routing by query shape ([search](docs/search.md), [ranking](docs/ranking.md)).
- **Code graph.** Definitions, references, calls, imports, type hierarchy, tests and ownership, built from tree-sitter and, where available, precise indexers ([graph](docs/graph.md), [precise graph](docs/precise-graph.md)).
- **Wide language support.** Grammar-based parsing for C, C++, C#, Go, Java, JavaScript, Kotlin, Python, Rust and TypeScript/TSX; pattern-based support for Bash, Dart, Elixir, GraphQL, Lua, PHP, Protocol Buffers, Ruby, Scala, SQL, Swift and Thrift ([parsing](docs/parsing.md)).
- **Cited, budgeted context.** Every answer cites `path:start-end@commit`; `context_pack` fits cited context to a token budget, and `validate` checks an answer's citations ([context](docs/context.md), [citations](docs/citations.md)).
- **Always fresh.** A per-user daemon indexes in the background and overlays unsaved working-tree changes ([daemon](docs/daemon.md), [worktree](docs/worktree.md)).
- **Safe changes.** A change agent works in a sandbox; every proposal passes verification gates (build, tests, policy, secrets, property and fuzz checks) before review ([change agent](docs/change-agent.md), [verification](docs/verification.md), [sandbox](docs/sandbox.md)).
- **Security first.** Content is treated as untrusted and trust-labelled, secrets are redacted, and access is enforced per repository and path ([threat model](docs/security/threat-model.md), [access control](docs/access-control.md)).
- **Server mode.** Webhook pipeline, Postgres catalogue, object storage, sharded query nodes, audit log, key rotation, Helm chart and observability dashboards ([services](docs/services.md), [operations](docs/operations.md)).

## Project status

> [!WARNING]
> CeRAG is **pre-release (v0.1.0)**. It is not yet recommended for production use.

All planned build phases are implemented. Before a general-availability release, these are still open:

- Tool-definition token cost and tool-selection accuracy have not yet met their release targets ([BP-58 evaluation](docs/eval/bp58/)).
- No signed release binaries have been published yet, so `cerag update` refuses to run; build from source for now.
- The write pilot, penetration test and security sign-off are open.

The full gate list is in [docs/ga-readiness.md](docs/ga-readiness.md), and per-phase notes are in [docs/phase-status.yaml](docs/phase-status.yaml).

## Quick start

### Requirements

- macOS or Linux on arm64 or x86-64 (Windows through WSL 2)
- `git` 2.31 or later
- To build from source: [rustup](https://rustup.rs). The pinned toolchain (Rust 1.99) installs itself on first build.

### Build from source

```bash
git clone https://github.com/ksypinro/CeRAG.git
cd CeRAG
cargo build --release --locked -p cerag-cli
```

The binary is `target/release/cerag`. Copy it onto your `PATH`:

```bash
install -m 755 target/release/cerag ~/.local/bin/cerag
```

Grammars and query packs are compiled into the binary, so no other files are needed. Once releases are published, `scripts/install.sh` installs a checked release; see [docs/install.md](docs/install.md).

### Check the installation

```bash
cerag doctor /path/to/repo
```

### Connect an agent

Register CeRAG as an MCP server. For Claude Code:

```bash
claude mcp add cerag -- cerag mcp --repo /path/to/repo
```

Other MCP clients use the same command in their configuration:

```json
{ "command": "cerag", "args": ["mcp", "--repo", "/path/to/repo"] }
```

The first `cerag mcp` starts the per-user daemon, which indexes the repository in the background. Until the first index is ready, answers come from a live scan of the working tree and say so.

## Usage

The tools are also available from the shell, run inside a repository:

```bash
cerag index                                    # index HEAD
cerag search "retry backoff"                   # routed search
cerag search 'fn \w+_handler' --mode regex     # regex search
cerag symbol ConnectionPool                    # definition, signature, use counts
cerag references ConnectionPool                # every use, grouped by file
cerag repo-map --budget 2000                   # ranked overview of the repository
cerag open src/main.rs:10-40                   # line-numbered content
cerag impact parse_config                      # tests, owners and dependents a change may affect
cerag explain rank "retry backoff" src/net.rs  # why a result ranked where it did
```

Run `cerag --help` for every command, including server administration (`cerag server ...`), observability (`cerag observe ...`) and cost reporting (`cerag cost ...`).

Repository settings live in an optional `.cerag.yaml`. Check it with `cerag config check . --explain`; its schema is [docs/schema/cerag-config.schema.json](docs/schema/cerag-config.schema.json).

## How it works

<p align="center">
  <img src="docs/architecture/gifs/how-it-works.gif" alt="Animated pipeline in four rows. Index: a Git repository is classified, parsed in a sandbox into facts, linked and built into a code graph. Store: the graph goes to a content-addressed store, which feeds the lexical, symbol and vector indexes that parsing also fills. Serve: retrieval ranks, cites and budgets results, which reach coding agents through MCP and the CLI. Change: a change agent works from the same evidence, edits in a sandbox, passes verification gates and produces a proposal for review.">
</p>

The Rust workspace has one crate per boundary, including `cerag-core` (shared types, trust labels, flags), `cerag-parse`, `cerag-facts`, `cerag-link`, `cerag-lexical`, `cerag-vector`, `cerag-retrieve`, `cerag-context`, `cerag-tools`, `cerag-mcp`, `cerag-daemon`, `cerag-server`, `cerag-agent`, `cerag-sandbox`, `cerag-verify` and `cerag-cli` (the `cerag` binary). Architecture decisions are recorded in [docs/adr/](docs/adr/).

To see the whole system at once, open the **[interactive architecture explorer](https://ksypinro.github.io/CeRAG/architecture/explorer.html)**. It shows:

- a live map of the components, with five runtime flows you can play step by step
- every design diagram, animated
- a details panel for each component, with its callers, crates, diagrams, pseudocode and source files
- a crate explorer that shows what each crate depends on

The written chapters it is built from are in [docs/architecture/](docs/architecture/README.md).

### Four key flows

Each animation follows one flow from the design chapters, step by step. Select a title to open that section in the explorer.

<table>
  <tr>
    <td width="50%" valign="top">
      <a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html#s3-3"><b>Parse and chunk a file</b></a><br>
      <sub>A bounded worker, or pattern extraction, turns each eligible file into positional facts. The facts are then split into chunks with IDs, scope context and headers.</sub><br>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/gifs/parse-and-chunk-dark.gif">
        <img src="docs/architecture/gifs/parse-and-chunk-light.gif" width="380" alt="Animated flow: parse and chunk an eligible file">
      </picture>
    </td>
    <td width="50%" valign="top">
      <a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html#s5-2"><b>Search</b></a><br>
      <sub>A query is routed by its shape to deterministic or ranked lanes. The lanes are fused by rank, optionally reranked, and rendered as cited excerpts within the budget.</sub><br>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/gifs/search-dark.gif">
        <img src="docs/architecture/gifs/search-light.gif" width="380" alt="Animated flow: route, retrieve, fuse and render search results">
      </picture>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html#s5-4"><b>Fit a cited context pack</b></a><br>
      <sub>Seeds from explicit paths, a diff or a search are expanded through the graph. Variants are then fitted and re-rendered until the pack is under its token budget.</sub><br>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/gifs/context-pack-dark.gif">
        <img src="docs/architecture/gifs/context-pack-light.gif" width="380" alt="Animated flow: assemble a cited context pack under a hard budget">
      </picture>
    </td>
    <td width="50%" valign="top">
      <a href="https://ksypinro.github.io/CeRAG/architecture/explorer.html#s7-5"><b>Verify a change</b></a><br>
      <sub>A candidate patch is rebuilt on independent trees, tested four ways and run through the gates. The result is a report with an attestation, or a blocked or draft-only outcome.</sub><br>
      <picture>
        <source media="(prefers-color-scheme: dark)" srcset="docs/architecture/gifs/verification-dark.gif">
        <img src="docs/architecture/gifs/verification-light.gif" width="380" alt="Animated flow: verify a candidate under independent policy">
      </picture>
    </td>
  </tr>
</table>

## Repository layout

| Path | Contents |
|---|---|
| [`crates/`](crates/) | The Rust workspace |
| [`languages/`](languages/) | Language registry and tree-sitter query packs, built into the binary |
| [`rules/`](rules/) | File classification and context-expansion rules, built into the binary |
| [`sdk/`](sdk/) | Python and TypeScript code-mode libraries, and an agent skill |
| [`deploy/`](deploy/) | Docker Compose stack, Helm chart, Grafana and Prometheus configuration |
| [`docs/`](docs/) | User, operator and security documentation, ADRs and evaluation reports |
| [`eval/`](eval/) | Python evaluation harness and task sets |
| [`fuzz/`](fuzz/) | Fuzz targets (nightly toolchain) |
| [`ml/`](ml/), [`scripts/`](scripts/) | Data-preparation and development scripts |
| `requirement.md`, `implementation-plan.md`, `requirement-book.html` | The requirements, build plan and design book the project was built from |

## Documentation

| Topic | Documents |
|---|---|
| Getting started | [Install](docs/install.md), [tools](docs/tools.md), [tool contract](docs/contract.md) |
| Operating | [Operations](docs/operations.md), [fleet](docs/fleet.md), [server storage](docs/server-storage.md), [observability](docs/observability.md), [operational drills](docs/operational-drills.md) |
| Security | [Threat model](docs/security/threat-model.md), [controls](docs/security/controls.yaml), [red team](docs/security/red-team.md), [sandbox](docs/sandbox.md), [access control](docs/access-control.md) |
| Changes | [Change agent](docs/change-agent.md), [proposer policy](docs/proposer-policy.md), [verification](docs/verification.md) |
| Evaluation | [Accuracy](docs/accuracy.md), [evaluation reports](docs/eval/), [evaluation harness](eval/README.md) |
| Design | [Interactive architecture explorer](https://ksypinro.github.io/CeRAG/architecture/explorer.html), [architecture chapters](docs/architecture/README.md), [architecture decisions](docs/adr/), [GA readiness](docs/ga-readiness.md) |

## Development

```bash
make check    # format, clippy, tests, Python tests, dependency policy
make ci       # every CI job, run locally
```

Hosted CI is not used; local CI is the check before every pull request. Setup, conventions and the definition of done are in [CONTRIBUTING.md](CONTRIBUTING.md).

## Contributing

Contributions are welcome: bug reports, documentation fixes, new language packs and code. Please read [CONTRIBUTING.md](CONTRIBUTING.md) and follow the [Code of Conduct](CODE_OF_CONDUCT.md). For larger changes, open an issue first to agree on the approach.

## Security

Please do not report vulnerabilities in public issues. See [SECURITY.md](SECURITY.md) for how to report one privately.

## License

CeRAG is released under the [MIT License](LICENSE).

Third-party crates keep their own licences; the allowed set is enforced by [`deny.toml`](deny.toml).
