# CeRAG software architecture

| Document property | Value |
|---|---|
| System | CeRAG, Codebase Engineering RAG |
| Status | As-built design of the pre-release v0.1.0 codebase |
| Source baseline | `2c84992840981a00418b386495bedb7104ab86e6` |
| Audience | Maintainers, integrators, operators, reviewers, and contributors |
| Views | Context, logical components, runtime interactions, deployment, data, and implementation |
| Notation | Mermaid component, control-flow, and sequence diagrams. Pseudocode names model the Rust and Python entry points. |

Start with the high-level design for the system boundary, deployment, and end-to-end flows. Each low-level chapter groups related components and follows their code paths through normal operation, recovery, and important decision branches. The coverage matrix links every tracked Rust and Python implementation module in the documented subsystems back to its chapter.

| Phase | Document | Scope |
|---|---|---|
| 1 | [High-level design](01-high-level-design.md) | Context, components, runtime flows, deployment, data and invariants |
| 2 | [Interfaces and local runtime](02-interfaces-local-runtime.md) | CLI, operation API, MCP transports, daemon and indexer |
| 2 | [Repository ingestion and storage](03-ingestion-storage.md) | Git, classification, parsing, facts, chunking, CAS, catalogue and overlays |
| 2 | [Code intelligence](04-code-intelligence.md) | Project topology, graph and evidence layers, history and derived knowledge |
| 3 | [Retrieval and context](05-retrieval-context.md) | Lexical and vector search, fusion, tools, packing and model adapters |
| 3 | [Hosted services](06-hosted-services.md) | Connectors, intake, pipeline, authorization, storage, fleet and hybrid reuse |
| 4 | [Change orchestration and verification](07-change-verification.md) | Managed runs, write tools, policy, sandbox, build environment, verification and review |
| 4 | [Operations, integration and evaluation](08-operations-evaluation.md) | Core contracts, telemetry, operations, SDKs, evaluation, testing and delivery |
| 5 | [Implementation coverage](09-implementation-coverage.md) | Workspace dependency and source-to-design index |

The architecture describes the checked-in implementation. Operational claims are bounded by the code, checked-in fixtures and documented checks for this revision. The architecture review used static source inspection. See [release readiness](../ga-readiness.md), [implementation status](../phase-status.yaml), and [architecture decision records](../adr/README.md) for rollout and decision history.

## Interactive explorer

The [architecture explorer](https://ksypinro.github.io/CeRAG/architecture/explorer.html) combines these chapters into one page. It adds a live component map with five narrated runtime flows, an animated version of every diagram, a details panel for each component and a crate explorer. GitHub Pages serves it from the `docs` folder on `main`.

`explorer.html` is generated from the chapters by [`explorer/build.py`](explorer/build.py) and the page layout in [`explorer/template.html`](explorer/template.html). After editing a chapter, rebuild it and commit the result:

```bash
python3 docs/architecture/explorer/build.py
```

The build checks every repository link, every `#L` line anchor and every crate dependency row against `Cargo.toml`. It exits with an error if a link is broken.

### README animations

The GIFs in [`gifs/`](gifs/) are rendered from the explorer by [`explorer/render_gifs.mjs`](explorer/render_gifs.mjs):

- `architecture.gif` is a tall poster of the component map that plays the five runtime flows. The project README opens with it.
- `how-it-works.gif` plays the README's pipeline (index, store, serve and change) as one flow, lighting each component as the flow reaches it.
- Each `<diagram>-light.gif` and `<diagram>-dark.gif` pair steps through one chapter diagram. The README's key flows show the one that matches the reader's GitHub theme.

Rebuild the explorer first, then render. The script needs Node.js, Google Chrome (set `CHROME` to use another Chromium binary) and `ffmpeg`:

```bash
node docs/architecture/explorer/render_gifs.mjs
```

It drives the page in headless Chrome with a temporary profile, steps each animation frame by frame, and encodes the frames with `ffmpeg`. The diagrams it renders are listed in `DIAGRAMS` at the top of the script.
