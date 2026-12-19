# 5. Low-level design · Retrieval and context

Production routing and result fusion live in `cerag-tools`. The `cerag-retrieve` crate is a workspace placeholder with no executable routing code at this revision. The lexical, vector, context and model libraries provide independent services behind the tools.

[Architecture index](README.md)

## 5.1 Tool registry, snapshot resolution and navigation

The registry fixes operation definitions, profiles and dispatch. The engine selects the repository and view, constrains path audiences and keeps versioned caches. The envelope carries scope, freshness, layers, citations, truncation and pagination metadata.

### Read tool subcomponents

```mermaid
flowchart LR
  R["Tool tables, profiles and input schemas"]
  E["Engine, target and freshness"]
  V["Indexed View and bounded LiveTree"]
  P["Pager, cursor signer and result budget"]
  N["File, symbol, graph, history and metadata operations"]
  C["Context, notes, state and citation-validation operations"]
  O["Envelope, trace decisions and renderers"]
  R -->|"validated inputs and call context"| E
  E -->|"select authorized repository snapshot"| V
  V -->|"visible records, text and graph"| N
  V -->|"visible candidates and citation scope"| C
  N -->|"capped candidate stream"| P
  C -->|"budgeted results"| P
  P -->|"page, notes and citations"| O
```

### Resolve a read request and apply scope

```mermaid
flowchart TD
  A["Resolve operation in active profile and validate schema"]
  B["Resolve authorized repository and path audience"]
  C{"Is caller path-audience restricted?"}
  D["Require HEAD semantics and matching audience index"]
  E["Select explicit ref or commit, otherwise overlay then HEAD"]
  F{"Indexed view available?"}
  G["Use bounded live fallback if permitted"]
  H["Return typed unavailable or invalid-ref error"]
  I["Enforce freshness, execute tool and fit response"]
  A -->|"valid tool call"| B
  B -->|"context"| C
  C -->|"yes"| D
  C -->|"no"| E
  D -->|"audience ref"| F
  E -->|"generation ref"| F
  F -->|"eligible local absence"| G
  F -->|"unavailable without fallback"| H
  F -->|"yes"| I
  G -->|"live capabilities"| I
```

#### Resolve and serve representative read tools

```mermaid
sequenceDiagram
  participant A as Operation API
  participant D as Tool dispatch
  participant E as Engine
  participant V as View
  participant P as Envelope and pager
  A->>D: profiled call with inputs and caller scope
  D->>E: validate schema and resolve repository, ref and freshness
  E->>V: open immutable generation, overlay, audience or live view
  alt file or symbol navigation
    D->>V: fetch tree, outline, match or rendered range
  else graph or metadata
    D->>V: resolve target and load graph, history, issues or CI as allowed
  else citation or session utility
    D->>V: validate evidence, pack state or discover tools
  end
  V->>P: scoped candidate rows with provenance
  P-->>A: fixed-budget response or typed error
```

The registry defines 18 tools. The `core` profile loads 8: `search`, `open`, `tree`, `outline`, `symbol`, `references`, `history` and `repo_map`. The `full` profile loads 16, every tool except `find_tools` and `builds`. The `progressive` profile loads the core tools and `find_tools`, then can call any tool that `find_tools` returns. That is the only way to reach `builds`.

| Tools | Main backing logic |
|---|---|
| `search`, `open`, `tree`, `outline`, `symbol` | Query lanes, path location, manifest or live scan, positional facts and content views |
| `references`, `graph`, `dependencies`, `tests`, `impact`, `repo_map` | Target selection, scoped graph traversal, project and test evidence, rank and limits |
| `history`, `issues`, `builds`, `index_status` | Git history and revisions, catalogue artefacts and CI, layer health and scope |
| `context_pack`, `validate`, `find_tools` | Evidence assembly, citation checks, progressive tool discovery, and session state compaction through `context_pack`'s `state` argument |

Supporting modules that are not agent tools: `explain` gives rank and edge decisions to people and evaluation tooling through `cerag explain`, `context_files` and `notes` decide instruction and note applicability, and `capture` records opt-in replay evidence.

#### Tool dispatch and scope pseudocode

```text
dispatch(profile, operation, args, caller):
    definition = require_callable_in_profile(profile, operation)
    validate(definition.input, args)
    target = authorize_repository(caller, args.repo)
    if caller.has_path_audience(target):
        view = require_audience_HEAD_view(target, args.ref)
    else:
        view = resolve_ref_commit_or_default_overlay(target, args.ref)
        if absent and live_allowed: view = bounded_live_tree(target)
    if args.require_fresh: require_fresh(view)
    rows = run_operation(definition, args, view)
    return envelope_with_budgets_cursor_notes_and_citations(rows, view)
```

Source: [`mod.rs · fn loaded(`](../../crates/cerag-tools/src/tools/mod.rs#L147), [`mod.rs · fn dispatch(`](../../crates/cerag-tools/src/tools/mod.rs#L371), [`engine.rs · pub fn resolve(`](../../crates/cerag-tools/src/engine.rs#L526), [`view.rs · pub fn allows(`](../../crates/cerag-tools/src/view.rs#L323), [`envelope.rs`](../../crates/cerag-tools/src/envelope.rs), [`cursor.rs`](../../crates/cerag-tools/src/cursor.rs), [`state_pack.rs`](../../crates/cerag-tools/src/tools/state_pack.rs).

## 5.2 Lexical, symbol, regex and hybrid search

`cerag-lexical` creates fielded term and positional indexes, symbol lookup tables and trigram postings. `cerag-tools` chooses search lanes by mode and query shape, applies visibility and class filters, then fuses and optionally reranks visible items. Optional expansion, descriptions, learned features and model paths depend on configuration and route.

### Retrieval subcomponents

```mermaid
flowchart LR
  I["Fielded lexical shards and identifier tokenization"]
  S["Symbol and path lookup"]
  T["Trigram filter and regex verification"]
  Q["Query router and optional decomposition"]
  D["Dense, expansion and derived descriptions"]
  F["Fusion, diversity and rerank stages"]
  V["Cited content view, page and decision trace"]
  I -->|"ranked and literal candidates"| Q
  S -->|"exact paths and symbols"| Q
  T -->|"verified regex candidates"| Q
  Q -->|"eligible semantic or concept routes"| D
  Q -->|"deterministic candidate lists"| F
  D -->|"optional scored lists"| F
  F -->|"selected positions"| V
```

### Route, retrieve, fuse and render search results

```mermaid
flowchart TD
  A["Normalize query, route mode, filters and cursor"]
  B{"Exact, path, symbol or regex route?"}
  C["Run eligible deterministic lanes"]
  D["Run ranked and expansion lanes and available dense or issue paths"]
  E["Fuse by rank while preserving lane reasons"]
  F{"Optional rerank or expansion admitted?"}
  G["Reorder bounded candidates using selected stage"]
  H["Render safe cited excerpts with filters and budgets"]
  A -->|"route plan"| B
  B -->|"yes"| C
  B -->|"concept, change, issue or explicit semantic mode"| D
  C -->|"lane results"| E
  D -->|"lane results and degradation notes"| E
  E -->|"scoped candidates"| F
  F -->|"yes"| G
  F -->|"no"| H
  G -->|"ranked results"| H
```

#### Build lexical shards and query deterministic lanes

```mermaid
sequenceDiagram
  participant I as Ingest
  participant L as Lexical index
  participant T as Trigram and symbol tables
  participant Q as Search tool
  participant V as Snapshot view
  I->>L: add allowed fields and masked text at known positions
  L->>T: store term, positional, symbol and trigram indexes
  Q->>V: load base shards, overlay and tombstones
  alt path or identifier
    Q->>L: match path, exact symbol or literal token
  else regex
    Q->>T: plan conservative candidate set
    Q->>V: verify candidates against eligible text
  else ranked
    Q->>L: run fielded scoring against allowed content
  end
  L-->>Q: ranked candidates with positions
```

#### Hybrid search and fallback

```mermaid
sequenceDiagram
  participant Q as Search router
  participant L as Lexical and expansion
  participant D as Dense and optional rank lanes
  participant M as Model gateway
  participant F as Fusion and materialization
  Q->>L: plan eligible symbolic and ranked searches
  opt dense route and compatible layer
    Q->>D: use allowed namespaces and snapshot filters
    D->>M: embed query with compatible model
    M-->>D: vector or policy, spend or provider failure
    D-->>Q: dense matches or degradation
  end
  Q->>F: fuse visible candidates and preserve decisions
  opt configured eligible reranker
    F->>M: rerank bounded inputs
    M-->>F: optional order and scores
  end
  F-->>Q: source citations, route, limits and page information
```

#### Retrieval pseudocode

```text
search(view, request):
    plan = route_or_override(request.query, request.mode)
    lanes = []
    for lane in allowed_paths(plan):
        if lane.needs_model and layer_or_policy_unavailable(view, lane):
            report_degradation(lane)
        else:
            lanes.add(search_lane(lane, view.allowed_shards_and_filters, request))
    merged = fuse_by_reciprocal_rank_and_location(lanes)
    ranked = optional_expansion_and_reranking(plan, merged, visible_sources_only)
    return materialize_cited_page(ranked, request.budget, request.cursor)
```

Source: [`index.rs`](../../crates/cerag-lexical/src/index.rs), [`search.rs`](../../crates/cerag-lexical/src/search.rs), [`trigram.rs`](../../crates/cerag-lexical/src/trigram.rs), [`router.rs · pub fn route(`](../../crates/cerag-tools/src/router.rs#L393), [`search.rs`](../../crates/cerag-tools/src/tools/search.rs), [`learned.rs`](../../crates/cerag-tools/src/learned.rs), [`lib.rs`](../../crates/cerag-retrieve/src/lib.rs).

## 5.3 Vector namespaces and model gateway

`cerag-models` defines embedding, reranking and completion contracts. It applies provider approval, repository processing policy, input redaction and spend limits before crossing model boundaries. `cerag-vector` supplies flat, HNSW and SQLite adapter implementations; `cerag-server` also provides pgvector. The dense tool loads a compatible generation’s embedding space and filters eligible namespaces and paths before scoring.

### Embedding and model subcomponents

```mermaid
flowchart LR
  C["Eligible chunks and embedding pipeline"]
  G["Model gateway, approval and spend reservation"]
  A["Local and remote provider adapters"]
  S["Embedding cache, blocks and generation attachment"]
  V["VectorStore backends per namespace"]
  D["Dense query adapter and rerankers"]
  C -->|"missing, bounded embedding batches"| G
  G -->|"approved redacted requests"| A
  A -->|"normalized results and usage"| G
  G -->|"validate and cache vectors"| S
  S -->|"load generation-compatible spaces"| V
  D -->|"query embedding, rerank or reasoning"| G
  D -->|"filtered neighbor search"| V
```

### Build or query a vector space under model policy

```mermaid
flowchart TD
  A["Select permitted model, task and purpose"]
  B{"Approval, processing policy and spend permit call?"}
  C["Return structured refusal or degrade"]
  D["Redact inputs, fetch credentials only at request boundary"]
  E{"Embedding build or query?"}
  F["Cache or batch chunks, validate shape and publish embedding set"]
  G["Embed query, select namespaces and filtered nearest neighbors"]
  H["Record usage and return IDs, positions or model result"]
  A -->|"request"| B
  B -->|"no"| C
  B -->|"yes"| D
  D -->|"admitted model operation"| E
  E -->|"generation build"| F
  E -->|"query"| G
  F -->|"stored layer metadata"| H
  G -->|"scored neighbor IDs"| H
```

#### Attach embeddings and reuse cached vectors

```mermaid
sequenceDiagram
  participant I as Index job
  participant P as Embedding pipeline
  participant G as Gateway and adapter
  participant S as CAS and catalogue
  I->>P: enumerate eligible masked chunks and model identity
  P->>S: look up approved input keys
  loop bounded missing batches
    P->>G: reserve and embed
    G-->>P: dimension-checked vectors, usage or typed refusal
    P->>S: write reusable vectors and ordered blocks
  end
  P->>S: publish vector attachment with model and scope
  S-->>I: embedding generation reference
```

#### Dense query and rerank request

```mermaid
sequenceDiagram
  participant T as Search stage
  participant G as Gateway
  participant P as Provider
  participant V as VectorStore
  T->>G: embed normalized query for generation model
  G->>G: enforce approval, class, scanner and budget
  alt call admitted
    G->>P: send sanitized bounded inputs
    P-->>G: embeddings or ranking and usage
    G-->>T: validated result and accounting
    T->>V: nearest neighbors in permitted namespaces and filters
    V-->>T: IDs and scores
  else refusal or failure
    G-->>T: typed degraded stage
  end
```

#### Vector and model pseudocode

```text
gateway_call(model, intent, inputs, scope):
    require_approved_for_purpose(model, scope.processing_policy)
    clean = require_complete_redaction(inputs)
    reserve_spend(scope, model, clean)
    result = provider(model).call(clean, credential_at_request_boundary)
    validate_shape_and_record_usage(result)
    return result

embed_generation(view, model):
    chunks = safe_eligible_chunks(view)
    batches = bounded_deduplicated_cache_misses(chunks, model)
    for batch in batches: store_valid_vectors(gateway_call(model, "embed", batch, view.scope))
    return attach_embedding_metadata_to_generation(view)
```

Source: [`gateway.rs`](../../crates/cerag-models/src/gateway.rs), [`pipeline.rs`](../../crates/cerag-models/src/pipeline.rs), [`mod.rs`](../../crates/cerag-models/src/adapters/mod.rs), [`lib.rs · pub trait VectorStore`](../../crates/cerag-vector/src/lib.rs#L55), [`embed.rs · pub fn publish(`](../../crates/cerag-catalog/src/embed.rs#L233), [`dense.rs · pub fn search(`](../../crates/cerag-tools/src/dense.rs#L211), [`pgvector.rs`](../../crates/cerag-server/src/pgvector.rs).

## 5.4 Context assembly, snapshot continuity and grounded output

`cerag-context` expands evidence from explicit, diff or search seeds. It merges duplicate ranges, weights relevance and importance, then fits progressively richer representations according to category reserves and dependencies. Citation validation and snapshot tokens maintain source anchoring across calls. Context notes and state packing extend the same scope to session workflows.

### Context subcomponents

```mermaid
flowchart LR
  S["Seed strategies and task-class rules"]
  E["Graph expansion and deduplication"]
  F["Variant fit, reserves and tokenizer"]
  R["Text, JSON, native citations and manifest"]
  C["Citation validation and snapshot continuity"]
  N["Notes, context files and state compaction"]
  S -->|"weighted seed evidence"| E
  E -->|"requirements and candidate variants"| F
  F -->|"ordered accepted and omitted items"| R
  R -->|"blob or commit citations and snapshot claims"| C
  C -->|"scoped session rehydration"| N
```

### Assemble a cited context pack under a hard budget

```mermaid
flowchart TD
  A["Select snapshot, rules, task class and budget"]
  B{"Explicit, diff or search seeds?"}
  C["Resolve seed paths and evidence"]
  D["Run bounded task search"]
  E["Expand graph, coalesce ranges and collapse similar candidates"]
  F["Score variants and fit reserves, then redistribute"]
  G{"Rendered token count over cap?"}
  H["Lower least useful eligible variant and re-render"]
  I["Return text, manifest, snapshot, citations and omissions"]
  A -->|"seed strategy"| B
  B -->|"explicit or diff"| C
  B -->|"search from task"| D
  C -->|"visible weighted seeds"| E
  D -->|"visible search hits"| E
  E -->|"fitted requirements"| F
  F -->|"rendered token count"| G
  G -->|"yes"| H
  H -->|"remeasure"| G
  G -->|"no"| I
```

#### Build, fit and validate a context pack

```mermaid
sequenceDiagram
  participant T as Context tool
  participant V as Scoped snapshot
  participant G as Expansion and rules
  participant F as Fitter and renderer
  participant C as Citation and snapshot helpers
  T->>V: select view and locate explicit or diff or search seeds
  V->>G: retrieve visible graph and source ranges
  G->>F: candidates, provenance, relevance and constraints
  F->>F: fit variants, allocate reserves and enforce hard measured cap
  F->>C: attach current citations and pack manifest
  C-->>T: pack, snapshot token and omitted suggestions
  opt later validation or refresh
    T->>C: submit citations and current snapshot claims
    C->>V: check matching paths, ranges and source identity
    C-->>T: validation results or changed evidence
  end
```

#### Context pseudocode

```text
pack(task, view, seeds, rules, budget):
    seeds = choose_explicit_diff_or_search_seeds(task, view, seeds)
    items = expand_by_task_rules(view, seeds)
    items = merge_ranges_and_deduplicate(items)
    variants = build_full_elided_signature_and_name_variants(items)
    chosen = fit_reserves_then_pool(variants, utility_per_token, dependencies)
    while count_tokens(render(chosen)) > budget:
        lower_least_useful_allowed_variant_and_recheck_dependencies(chosen)
    return render_with_snapshot_citations_and_manifest(chosen)
```

Source: [`pack.rs`](../../crates/cerag-context/src/pack.rs), [`expand.rs`](../../crates/cerag-context/src/expand.rs), [`fit.rs`](../../crates/cerag-context/src/fit.rs), [`snapshot.rs`](../../crates/cerag-context/src/snapshot.rs), [`grounding.rs`](../../crates/cerag-context/src/grounding.rs), [`context_pack.rs`](../../crates/cerag-tools/src/tools/context_pack.rs), [`validate.rs`](../../crates/cerag-tools/src/tools/validate.rs), [`notes.rs`](../../crates/cerag-tools/src/notes.rs).
