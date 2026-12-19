# 4. Low-level design · Code intelligence

The graph links positional facts from a repository snapshot. Projects and history add repository structure and changes over time. Precise, runtime, service and inferred attachments retain their own provenance and availability.

[Architecture index](README.md)

## 4.1 Projects, package topology and repository history

`cerag-projects` reads manifests and lockfiles for Cargo, npm, Python, Go, JVM, .NET, native and Bazel. It builds owned projects, dependency declarations, build-target relationships, configuration keys and licence hints. `cerag-history` computes symbol-aware diffs and co-change from Git; catalogue CI data can augment indexed test history independently.

### Project and history subcomponents

```mermaid
flowchart LR
  P["Ecosystem manifest and lockfile readers"]
  M["Projects, packages and visibility"]
  K["Config keys and licence detection"]
  G["Git commit, paths, rename and blame"]
  S["Symbol history and syntax diff"]
  C["Co-change window"]
  T["Dependency, history and test tool adapters"]
  P -->|"parsed project and dependency facts"| M
  K -->|"annotate project ownership and constraints"| M
  G -->|"base and target revisions and file changes"| S
  G -->|"bounded change history with renames"| C
  M -->|"scoped graph and package traversal"| T
  S -->|"classified changes and citations"| T
  C -->|"related files and confidence"| T
```

### Discover projects and follow repository changes

```mermaid
flowchart TD
  A["Select bounded snapshot inputs"]
  B{"Project discovery or history operation?"}
  C["Parse ecosystem manifests, locks and configuration"]
  D["Resolve in-repo projects and dependencies, attach licences and targets"]
  E["Load a bounded commit window and follow Git paths"]
  F{"Requested symbol history?"}
  G["Match definitions across versions and classify change"]
  H["Accumulate co-change or return filtered commit history"]
  I["Return scope-filtered result with provenance"]
  A -->|"request"| B
  B -->|"project"| C
  C -->|"manifest semantics"| D
  D -->|"topology"| I
  B -->|"history"| E
  E -->|"selected commits"| F
  F -->|"symbol path"| G
  F -->|"file or pair history"| H
  G -->|"syntax events"| I
  H -->|"commit or pair evidence"| I
```

#### Project discovery and dependency lookup

```mermaid
sequenceDiagram
  participant I as Graph builder
  participant P as Projects readers
  participant M as Snapshot manifests
  participant T as Link table and package catalogue
  I->>M: request eligible manifests and lockfiles
  M->>P: bounded source and repository-relative path
  P->>P: parse per ecosystem, map project ownership and build targets
  P->>T: project, dependency, licence and config annotations
  T-->>I: project graph and publishable package records
```

#### Symbol history and related-file signals

```mermaid
sequenceDiagram
  participant T as History or impact tool
  participant G as Git history
  participant H as History computation
  participant F as Versioned facts
  T->>G: get bounded commits and rename-aware path changes
  alt symbol history
    G->>H: prior and next file versions
    H->>F: obtain outlines and symbol ranges
    H->>H: pair symbols and classify changed signatures, bodies, names or locations
  else co-change
    G->>H: groups of changed paths
    H->>H: follow renames and count bounded file pairs
  end
  H-->>T: classified evidence and citations
```

#### Project and history pseudocode

```text
discover(tree):
    manifests = parse_known_build_manifests_and_lockfiles(tree)
    projects = assign_file_ownership_and_resolve_workspace_projects(manifests)
    return attach_dependencies_targets_visibility_config_and_licences(projects)

symbol_history(target, commits):
    for commit in commits:
        before, after = facts_across_rename_or_move(commit, target)
        mark_change_by_signature_body_name_and_location(before, after)
        if definition_added: stop_following()

cochange(history, target):
    for small_commit in bounded_rename_normalized_history:
        increment_counts_for_changed_pairs(small_commit)
    return pairs_with_support_and_conditional_frequency(target)
```

Source: [`lib.rs`](../../crates/cerag-projects/src/lib.rs), [`visibility.rs`](../../crates/cerag-projects/src/visibility.rs), [`packages.rs`](../../crates/cerag-catalog/src/packages.rs), [`symbols.rs`](../../crates/cerag-history/src/symbols.rs), [`syntax.rs`](../../crates/cerag-history/src/syntax.rs), [`cochange.rs`](../../crates/cerag-history/src/cochange.rs).

## 4.2 Syntactic linking, analysis and navigation

`cerag-link` groups positional facts by module and language, derives per-file summaries, and resolves uses against a symbol table. Candidate, inferred, resolved and exact labels preserve evidence strength. The table stores ordered nodes and edges, with forward and reverse access. A graph build also annotates owners, tests, documentation, importance and near-duplicates.

### Linker subcomponents

```mermaid
flowchart LR
  S["Summary and interface fingerprints"]
  M["Language-family modules and project configuration"]
  T["Symbol table and recorded queries"]
  R["Name, import, member and hierarchy resolver"]
  E["Columnar LinkTable and reverse index"]
  A["Ownership, tests, docs, rank, similarity and graph stats"]
  Q["Traversal, explanations and exports"]
  S -->|"summaries and interface hashes"| T
  M -->|"imports and language layout"| T
  T -->|"memoizable resolution queries"| R
  R -->|"evidence and confidence"| E
  A -->|"graph annotations and scores"| E
  E -->|"forward and reverse traversal"| Q
```

### Incremental graph build and traversal

```mermaid
flowchart TD
  A["Load manifest and facts, then prepare project and module maps"]
  B["Load or compute file summary"]
  C{"File facts and recorded query answers unchanged?"}
  D["Reuse resolved file edges"]
  E["Resolve scopes, imports, qualifiers, members and type hierarchy"]
  F["Merge resolved and candidate edges with metadata"]
  G["Compute ownership, test associations, importance and graph stats"]
  H["Store graph and cache references"]
  I["Navigate with tier, scope, depth and visibility constraints"]
  A -->|"loaded files"| B
  B -->|"cache comparison"| C
  C -->|"yes"| D
  C -->|"no"| E
  D -->|"prior file edges"| F
  E -->|"fresh edges"| F
  F -->|"combined base table"| G
  G -->|"persist generation indexes"| H
  H -->|"query snapshot"| I
```

#### Cached summary and graph resolution

```mermaid
sequenceDiagram
  participant C as Catalogue graph builder
  participant S as Segment cache
  participant T as Symbol table
  participant L as Linker
  participant G as LinkTable
  C->>S: load or write per-file summaries
  C->>T: construct lookup tables and module maps
  loop per indexed file
    C->>S: load previous resolution and query fingerprints
    S->>T: re-evaluate saved query answers
    alt answers and facts still match
      S-->>C: reuse prior resolved edges
    else changed input or answer
      C->>L: resolve local names, imports, packages and qualified members
      L->>T: record current queries and answer fingerprints
      L-->>C: classified edges and resolution cache
    end
  end
  C->>G: attach tests, owners, projects, documentation and scores
  G-->>C: link table and statistics for publication
```

#### Scoped navigation, test selection and graph export

```mermaid
sequenceDiagram
  participant Q as Graph or tests tool
  participant V as Snapshot view
  participant G as LinkTable
  participant A as Graph algorithms
  Q->>V: resolve target symbol or file in caller scope
  V->>G: load version-compatible graph and evidence
  Q->>A: traverse with relation, tier, depth and scope
  alt test or impact operation
    A->>G: combine test, use and change evidence
  else graph or map operation
    A->>G: traverse edges or sort by relevance and graph rank
  end
  A-->>Q: cited nodes, edge reasons and omissions
```

#### Graph pseudocode

```text
link(files, manifests):
    summary = memoized_file_summaries(files)
    table = build_symbol_table(summary, module_and_project_metadata(manifests))
    for file in files:
        if same_facts_and_query_answers(file, table): reuse_cached_edges(file)
        else: resolve_file(file, table, recording_lookup_answers = true)
    return assemble_columns_edges_and_reverse_index(
        add_tests_owners_docs_hierarchy_and_similarity()
    )

navigate(view, target, query):
    graph = view.version_compatible_graph_or_missing()
    root = view.resolve_visible_target(target)
    return collect_edges(graph, root, query.relation, query.min_tier, query.depth)
        .filter_visible(view)
        .attach_provenance()
```

Source: [`graph.rs · pub fn build`](../../crates/cerag-catalog/src/graph.rs#L52), [`lib.rs`](../../crates/cerag-link/src/lib.rs), [`summary.rs`](../../crates/cerag-link/src/summary.rs), [`symtab.rs`](../../crates/cerag-link/src/symtab.rs), [`resolve.rs`](../../crates/cerag-link/src/resolve.rs), [`table.rs`](../../crates/cerag-link/src/table.rs), [`traverse.rs`](../../crates/cerag-link/src/traverse.rs), [`similar.rs`](../../crates/cerag-link/src/similar.rs).

## 4.3 Precise, runtime, service and inference attachments

The catalogue can publish a same-commit successor with additional evidence. SCIP maps external indexer occurrences into blob-byte ranges. Local LSP sessions serve worktree navigation on demand. CI and instrumented runs supply coverage and reported observations. Schema and framework extractors supply service bindings. Analysis and model layers attach separately labelled inferred or externally supplied edges.

### Graph evidence subcomponents

```mermaid
flowchart LR
  P["Project precise index scheduling and SCIP translation"]
  L["Live LSP navigation"]
  C["CI job and coverage report adapters"]
  R["Runtime observation collector"]
  S["Schema, framework and service attachment"]
  I["Inference, analyser import and communities"]
  A["Catalogue attachment and compatible graph view"]
  P -->|"exact or partial precise layer"| A
  L -->|"local live surface alongside stored graph"| A
  C -->|"test outcomes and line coverage"| R
  R -->|"observed or reported runtime evidence"| A
  S -->|"versioned bindings and edges"| A
  I -->|"analyser or inferred evidence and statistics"| A
```

### Attach and resolve additional graph evidence

```mermaid
flowchart TD
  A["Select indexed repository snapshot and attachment kind"]
  B["Obtain eligible evidence from indexer, CI, source or model"]
  C["Validate identity, source positions and provenance"]
  D{"Evidence accepted?"}
  E["Record unavailable or partial layer and keep base usable"]
  F["Serialize scoped edges and layer metadata"]
  G["Publish successor against current ref version"]
  H["Resolve graph request with compatible layers"]
  I["Prefer exact matches and retain tier filters"]
  A -->|"pinned source"| B
  B -->|"raw report or source facts"| C
  C -->|"bounded validation"| D
  D -->|"no or partial"| E
  D -->|"sufficient valid evidence"| F
  F -->|"flush before publication"| G
  G -->|"new view"| H
  E -->|"base or partial fallback"| H
  H -->|"graph projection"| I
```

#### Precise indexing and live navigation

```mermaid
sequenceDiagram
  participant C as Precise or live CLI
  participant B as Build environment and sandbox
  participant X as Indexer or LSP
  participant P as Precise ingestion
  participant G as Catalogue and graph
  alt stored precise layer
    C->>B: select validated environment and project inputs
    B->>X: run bounded indexer for cache misses
    X->>P: emit SCIP documents
    P->>P: validate root, paths, bytes and position encoding
    P->>G: translate occurrences, then publish valid projects
    G-->>C: complete, partial or unavailable attachment
  else live worktree navigation
    C->>X: open or reuse local LSP session and send document request
    X-->>C: scoped navigational result
  end
```

#### CI, runtime, service and inferred evidence

```mermaid
sequenceDiagram
  participant C as Evidence command
  participant R as Reports or versioned source
  participant E as Attachment builder
  participant T as Graph table
  alt runtime or CI
    C->>R: ingest bounded reports or run validated sample
    R->>E: coverage, test identities and observed positions
    E->>E: map to source and omit changed or unsupported evidence
  else service or inference
    C->>R: read supported schemas, analyser reports or permitted model output
    R->>E: candidate bindings with source anchors
    E->>E: corroborate source and keep origin and confidence
  end
  E->>T: publish compatible edge set with version and provenance
  T-->>C: attachment status and warning counts
```

#### Attachments pseudocode

```text
publish_attachment(ref, source, kind):
    parent = catalogue.resolve_and_pin(ref)
    evidence = read_or_generate_bounded_inputs(parent, source, kind)
    valid = validate_project_paths_blob_identity_coordinates_and_tier(evidence)
    if no_accepted_evidence(valid): return unavailable_with_reasons
    key = store_layer(valid, parent.commit, extractor_version)
    segment_store.flush()
    return publish_same_commit_successor(ref, parent.expected_version, key)

graph_view(generation, query):
    graph = base_syntactic_table(generation)
    for layer in compatible_visible_attachments(generation):
        graph = merge_edges_preserving_provenance(graph, layer)
    return apply_exact_precedence_and_requested_tier(graph, query)
```

Source: [`precise.rs · pub fn ingest`](../../crates/cerag-catalog/src/precise.rs#L286), [`live_graph.rs`](../../crates/cerag-cli/src/live_graph.rs), [`runtime.rs · pub fn publish(`](../../crates/cerag-catalog/src/runtime.rs#L406), [`services.rs · pub fn publish(`](../../crates/cerag-catalog/src/services.rs#L996), [`inference.rs`](../../crates/cerag-catalog/src/inference.rs), [`reports.rs`](../../crates/cerag-catalog/src/ci/reports.rs), [`precise.rs`](../../crates/cerag-link/src/precise.rs).

## 4.4 Evidence-linked generated knowledge

`cerag-derived` generates chunk descriptions and file, module and repository summaries. An artefact is reusable while its inputs and cited blobs agree. Retrieval can opt into generated descriptions as ranking evidence and still renders cited source code as the result.

### Derived-knowledge subcomponents

```mermaid
flowchart LR
  C["Build corpus of eligible masked chunks"]
  G["Bottom-up generator and validation"]
  M["Approved model gateway and spend ledger"]
  D["Artefact store keyed by evidence and model"]
  I["Optional ranked description and summary fields"]
  Q["Snapshot admission and citation recheck"]
  C -->|"eligible code with numbered citations"| G
  G -->|"bounded approved prompt"| M
  M -->|"candidate sentences"| G
  G -->|"validated artefact"| D
  D -->|"load and build retrieval field"| I
  I -->|"recheck current cited blobs"| Q
```

### Generate and retrieve only current artefacts

```mermaid
flowchart TD
  A["Gather safe code chunks and source citations"]
  B{"Artefact key already cached and valid?"}
  C["Reuse stored sentences"]
  D["Ask approved model and validate cited claims"]
  E["Record refusal if invalid or budget exhausted"]
  F["Store accepted artefact and roll up to parent"]
  G{"Query layer enabled and cited blobs current?"}
  H["Add supported hit to ranking"]
  I["Skip artefact"]
  A -->|"source and model identity"| B
  B -->|"yes"| C
  B -->|"no"| D
  D -->|"invalid or refused"| E
  D -->|"valid"| F
  C -->|"retrieval time"| G
  F -->|"retrieval time"| G
  G -->|"yes"| H
  G -->|"no"| I
```

#### Build and query descriptions and summaries

```mermaid
sequenceDiagram
  participant C as Derived CLI
  participant G as Generator
  participant M as Model gateway
  participant S as Artefact store
  participant T as Search
  C->>G: build chunk, file, module and repository subjects
  loop bottom up
    G->>S: lookup input-dependent key
    opt missing and authorized
      G->>M: request evidence-linked sentences
      M-->>G: response or cap or policy failure
      G->>S: persist validated sentences and blob-bound citations
    end
  end
  T->>S: load enabled rank fields
  T->>T: discard mismatched blob citations and produce source hit
```

#### Derived artefact pseudocode

```text
generate(subject, inputs):
    key = artefact_identity(subject, inputs, model_version, prompt_version)
    if store.has_valid(key): return store.load(key)
    reply = approved_gateway.generate(bounded_safe_evidence(inputs))
    require_each_sentence_currently_supported_and_policy_clean(reply)
    return store.write(key, reply, least_trusted_input_class(inputs))

rank_derived_hits(query, snapshot):
    if layer disabled or route ineligible: return []
    return hits(query).filter(all_cited_blobs_match(snapshot))
```

Source: [`corpus.rs`](../../crates/cerag-derived/src/corpus.rs), [`generate.rs`](../../crates/cerag-derived/src/generate.rs), [`index.rs`](../../crates/cerag-derived/src/index.rs), [`derived_cmd.rs`](../../crates/cerag-cli/src/derived_cmd.rs).
