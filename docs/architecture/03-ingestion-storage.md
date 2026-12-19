# 3. Low-level design · Repository ingestion and storage

Intake produces durable, content-addressed facts and an immutable view of a repository revision. Git refs select source state. Catalogue refs select derived generations.

[Architecture index](README.md)

## 3.1 Git repository access

`cerag-git` wraps Git object, ref, tree and history operations and supplies worktree delta and snapshot routines. Reads distinguish regular executable and non-executable blobs, symlinks and submodule pointers. Path and transport checks apply at the boundary.

### Git subcomponents

```mermaid
flowchart LR
  R["Repo and hardened Git command builder"]
  O["Revision, ref, tree and batch blob access"]
  H["Log, changed paths, rename and blame"]
  W["Worktree enumeration and raw hashing"]
  S["Temporary-index snapshots and restore"]
  R -->|"object and revision operations"| O
  R -->|"history operations"| H
  W -->|"compare base and record blobs"| O
  S -->|"capture working state"| W
  S -->|"build tree and snapshot ref"| O
```

### Read repository inputs or capture worktree state

```mermaid
flowchart TD
  A["Resolve repository and requested commit"]
  B{"Operation requires working-tree state?"}
  C["Enumerate commit tree and safe paths"]
  D["Read eligible objects through bounded batch reader"]
  E["Compute tracked and eligible untracked changes"]
  F{"Select delta, snapshot or restore?"}
  G["Return delta with blob identities"]
  H["Compose tree using temporary index and advance snapshot ref"]
  I["Capture current state then restore requested snapshot"]
  A -->|"repository target"| B
  B -->|"object-only request"| C
  C -->|"permitted entries"| D
  B -->|"worktree request"| E
  E -->|"safe working state"| F
  F -->|"delta"| G
  F -->|"snapshot"| H
  F -->|"restore"| I
```

#### Read Git objects and build a local snapshot

```mermaid
sequenceDiagram
  participant C as Ingest or worktree CLI
  participant R as Repo
  participant G as Git object interface
  participant W as Worktree snapshot
  alt commit ingestion
    C->>R: resolve target and read tree
    R->>G: resolve, list and batch-read eligible objects
    G-->>R: modes, paths, object bytes or bounded error
    R-->>C: validated records
  else snapshot or restore
    C->>W: capture worktree state
    W->>R: enumerate deltas and hash raw bytes
    W->>G: temporary index to tree, commit and snapshot ref
    opt restore requested
      W->>G: read target snapshot objects and modes
      W->>W: apply safe paths and remove tracked state absent in target
    end
    W-->>C: snapshot or restore result
  end
```

#### Repository inputs pseudocode

```text
git_tree_source(repo, revision):
    commit = resolve_commit(revision)
    for entry in ls_tree(commit):
        if unsafe(entry.path): skip and count
        yield entry with Git mode and object id
    read regular blobs within configured caps when requested

snapshot(workspace):
    changes = compare_tracked_and_untracked_against_HEAD()
    tree = write_tree_of_HEAD_plus_raw_changes_using_temporary_index()
    id = write_snapshot_commit_and_update_private_ref(tree, parent = HEAD)
    trim_snapshot_history()
    return id

restore(snapshot_id):
    snapshot(current_workspace)
    apply_safe_path_changes_from_requested_snapshot()
```

Source: [`lib.rs · pub fn git_command(`](../../crates/cerag-git/src/lib.rs#L70), [`lib.rs · pub fn check_path(`](../../crates/cerag-git/src/lib.rs#L170), [`worktree.rs`](../../crates/cerag-git/src/worktree.rs).

## 3.2 Classification and content views

`cerag-classify` separates a path decision from a bounded blob scan and a rendered content view. Precedence starts with path limits and ignore rules, then repository configuration, attributes, header markers, path patterns, and content heuristics. Git entries without readable content and restricted classes have distinct indexability and rendering policies.

### Classification subcomponents

```mermaid
flowchart LR
  P["Path rules, attributes and class precedence"]
  R["Vendored rule definitions"]
  S["Blob scanner and encoding detection"]
  U["Unicode and secret findings"]
  V["ContentView and line preserving redaction"]
  R -->|"generated and vendored rules"| P
  R -->|"header and scanning rules"| S
  P -->|"class policy and precedence"| V
  S -->|"positions and reason codes"| U
  U -->|"renderable findings"| V
```

### Classify and prepare a displayable file view

```mermaid
flowchart TD
  A["Validate path and load revision-specific controls"]
  B{"Ignored or non-readable entry?"}
  C["Record path-only class information"]
  D["Scan or reuse the blob-level result"]
  E{"Complete and allowed for content?"}
  F["Merge class winners and record findings"]
  G["Render with masking and Unicode annotation"]
  A -->|"class rules"| B
  B -->|"yes"| C
  B -->|"no"| D
  D -->|"encoding and findings"| E
  E -->|"no"| C
  E -->|"yes"| F
  F -->|"sanitized representation"| G
```

#### Scan reuse and content filtering

```mermaid
sequenceDiagram
  participant I as Ingest
  participant P as Path classifier
  participant S as Scan segment store
  participant V as ContentView
  I->>P: classify path and mode using pinned controls
  alt path eligible for a scan
    I->>S: lookup scan identity
    opt cache miss
      I->>S: inspect bounded blob and store findings by position
    end
    S-->>I: encoding and scan summary
  end
  opt content requested
    I->>V: combine record, scan and source bytes
    V-->>I: redacted view or withheld reason
  end
```

#### Classification pseudocode

```text
classify(entry, controls, segment_store):
    checks = path_limits_and_ignores(entry)
    if checks.withhold: return path_only_record(checks)
    scan = optional_cached_bounded_scan(entry, segment_store)
    classes = highest_precedence_decision_for_each_class(entry, controls, scan)
    return FileRecord(entry, classes, scan_reference)

display(record, source):
    require_renderable_classes_and_complete_matching_scan(record, source)
    render_by_line(mask_secret_values_and_annotate_unicode(source))
```

Source: [`path.rs`](../../crates/cerag-classify/src/path.rs), [`scan.rs`](../../crates/cerag-classify/src/scan.rs), [`view.rs`](../../crates/cerag-classify/src/view.rs), [`ingest.rs · pub fn masked_text`](../../crates/cerag-catalog/src/ingest.rs#L206), [`classification.md`](../../docs/classification.md).

## 3.3 Parsing, fact schema and chunking

`cerag-parse` selects a bundled language extractor, parses in a worker when configured, and emits `cerag-facts` records. The facts carry byte ranges, line offsets, outline, occurrences, roles, scopes and imports, plus extractor status and optional documentation or chunk metadata. `cerag-chunk` turns syntax or text into bounded spans and derives path- and scope-aware headers.

### Extraction subcomponents

```mermaid
flowchart LR
  P["Language registry and embedded packs"]
  R["Worker pool and isolation"]
  X["Grammar or pattern extractor"]
  F["FactSegment and positional schema"]
  T["Syntax chunking and text fallback"]
  C["ChunkSet, headers and stable identities"]
  P -->|"select extractor version"| R
  R -->|"framed bounded parse job"| X
  X -->|"definitions, bindings, imports and parse status"| F
  X -->|"reuse held syntax tree"| T
  F -->|"enrich chunk metadata"| C
  T -->|"emit ordered spans"| C
```

### Parse and chunk an eligible file

```mermaid
flowchart TD
  A["Select language and extraction policy"]
  B{"Grammar-backed input?"}
  C["Parse with bounded worker and recover affected definitions"]
  D["Use pattern or documentation extraction where supported"]
  E{"Worker failed or extraction incomplete?"}
  F["Persist typed failure or partial facts"]
  G["Materialize positional facts and scopes"]
  H{"Structural chunk spans available?"}
  I["Split or merge syntax spans and tile bytes"]
  J["Split text into sections, blocks and line windows"]
  K["Build chunk IDs, scope context and headers"]
  A -->|"registry selection"| B
  B -->|"yes"| C
  B -->|"no"| D
  C -->|"worker outcome"| E
  D -->|"extraction outcome"| E
  E -->|"failure or partial"| F
  E -->|"complete"| G
  F -->|"eligible fallback"| H
  G -->|"chunk inputs"| H
  H -->|"syntax spans"| I
  H -->|"text fallback"| J
  I -->|"ranges"| K
  J -->|"ranges"| K
```

#### Isolated extraction, timeouts and fallback

```mermaid
sequenceDiagram
  participant I as Ingest
  participant P as Worker pool
  participant W as Parser process
  participant F as Fact and chunk storage
  I->>P: submit uncached parse job with language and outline policy
  P->>W: send framed bytes and limits
  alt worker returns
    W->>W: parse, recover definitions as needed and collect facts
    W-->>P: facts, parse status and structural spans
  else worker fails or misses deadline
    P->>W: retire process
    P->>P: replace worker for later work
  end
  P-->>I: result or typed failure
  I->>F: persist facts and chunk set or failure record
```

#### Chunk boundaries and situating headers

```mermaid
sequenceDiagram
  participant X as Extraction
  participant C as Chunker
  participant B as ChunkSet builder
  participant D as Lexical or model index
  alt grammar tree available
    X->>C: syntax tree and token thresholds
    C->>C: split oversize nodes, merge and tile
  else text fallback
    X->>C: decoded content and document mode
    C->>C: sections, blocks or overlapping windows
  end
  C->>B: byte and line ranges
  B->>B: assign IDs and attach namespace, signatures and imports
  B-->>D: segment or header-plus-content input
```

#### Extract and chunk pseudocode

```text
derive_facts(file):
    extractor = registry.select(file.path, file.language)
    if extractor absent: return text_fallback
    policy = outline_only_if_required(file.classes, file.size)
    result = worker_pool.run(extractor, file.bytes, policy)
    if worker_failed(result): record_attempt_and_replace_worker()
    return facts_with_status(result)

chunk_file(file, facts):
    if facts contain structural chunk spans:
        spans = facts.chunk_spans
    else:
        spans = text_sections_then_blocks_then_line_windows(file.text)
    return ordered_chunks(spans, blob_id, version, enclosing_facts)
```

Source: [`lib.rs · pub fn extract_text(`](../../crates/cerag-parse/src/lib.rs#L31), [`extract.rs`](../../crates/cerag-parse/src/extract.rs), [`pool.rs`](../../crates/cerag-parse/src/pool.rs), [`worker.rs`](../../crates/cerag-parse/src/worker.rs), [`lib.rs · pub struct FactSegment`](../../crates/cerag-facts/src/lib.rs#L304), [`lib.rs · pub fn chunk_set(`](../../crates/cerag-chunk/src/lib.rs#L404).

## 3.4 Segment storage, manifests and full generation publication

`cerag-cas` exposes typed storage through `SegmentStore`. Local segments use compressed, validated payloads and durable file publication. The server provides its own wrapper and object backend. `cerag-catalog` maintains generation identity, versioned refs, history, metadata, manifests and retention under the `CatalogStore` contract.

### Store and ingest subcomponents

```mermaid
flowchart LR
  I["Ingest and per-file caches"]
  M["Merkle manifest and generation metadata"]
  L["Lexical, graph and optional evidence layer inputs"]
  S["SegmentStore and sealed object encoding"]
  C["CatalogStore and transactional ref history"]
  O["Retention, backup, migration and canaries"]
  I -->|"file records and manifest root"| M
  I -->|"eligible facts and lexical documents"| L
  L -->|"derived segments"| S
  M -->|"immutable objects"| S
  I -->|"flush then conditional publish"| C
  O -->|"select, switch and retain generations"| C
  O -->|"traverse and collect retained objects"| S
```

### Publish and retain a generation

```mermaid
flowchart TD
  A["Resolve source revision and read control inputs"]
  B["Classify, scan and extract eligible files"]
  C["Build manifest and reuse or build lexical shards"]
  D{"Lexical-first publication?"}
  E["Mark graph pending"]
  F["Reuse or link graph"]
  G["Flush immutable objects"]
  H["Publish generation with expected ref version"]
  I{"Concurrent writer published the same ID?"}
  J["Adopt equal generation or report a conflict"]
  K["Record observation and generation status"]
  L["Retain active, recent and pinned reachable segments"]
  A -->|"snapshot"| B
  B -->|"file records"| C
  C -->|"stage configuration"| D
  D -->|"yes"| E
  D -->|"no"| F
  E -->|"immutable references"| G
  F -->|"immutable references"| G
  G -->|"durable objects"| H
  H -->|"conflict"| I
  I -->|"compare IDs"| J
  H -->|"success"| K
  J -->|"equal ID"| K
  K -->|"later GC cycle"| L
```

#### Per-file identity and atomic ref publication

```mermaid
sequenceDiagram
  participant I as Ingest
  participant P as File processors and link layers
  participant S as CAS
  participant C as Catalogue
  I->>C: read current ref and version
  I->>P: build or reuse scans, facts, chunks and indexes
  P->>S: store file objects, shards and manifest nodes
  I->>S: flush staged writes
  S-->>I: durable segment references
  I->>C: publish immutable generation and move ref with version check
  alt transaction accepted
    C-->>I: new ref state and history
  else concurrent publish
    I->>C: check for already-published identical ID
    C-->>I: adopt equal generation or return conflict
  end
  I->>C: record observed commit after successful publish or adoption
```

#### Rollback, migration and garbage collection

```mermaid
sequenceDiagram
  participant O as Operator
  participant C as Catalogue
  participant M as Manifest traversal
  participant S as SegmentStore
  alt rollback
    O->>C: select historical generation and move ref
  else extractor migration
    O->>C: build candidates on parallel refs
    O->>C: compare candidates and conditionally switch serving refs
  else garbage collection
    O->>C: get current, recent and pinned generations
    C->>M: mark manifest tree, file segments and layer keys
    M->>S: enumerate and sweep unmarked older objects
    S-->>O: report retained and removed data
  end
```

#### Publish and retain pseudocode

```text
publish(repo, revision, ref, scope, lexical_only):
    commit = resolve(revision)
    files = process(read_revision_controls_and_eligible_entries(commit, scope))
    root = manifest.build(files)
    layers = reuse_or_build_lexical(root, files)
    if lexical_only: mark_graph_pending()
    else: layers.add(reuse_or_build_graph(files))
    previous = catalogue.resolve(ref)
    record = make_generation(commit, root, layers, extractor_and_config)
    segment_store.flush()
    state = adopt_if_same(catalogue.publish(record, ref, previous.version))
    catalogue.observe(ref, commit)
    return state

gc():
    live = traverse_manifests_and_layers(active_recent_and_pinned_generations())
    sweep_objects_outside(live, older_than = grace_interval)
```

Source: [`lib.rs · pub trait SegmentStore`](../../crates/cerag-cas/src/lib.rs#L167), [`store.rs · pub trait CatalogStore`](../../crates/cerag-catalog/src/store.rs#L18), [`ingest.rs · fn ingest_stage`](../../crates/cerag-catalog/src/ingest.rs#L728), [`catalog.rs · pub fn publish_with(`](../../crates/cerag-catalog/src/catalog.rs#L360), [`manifest.rs · pub fn diff`](../../crates/cerag-catalog/src/manifest.rs#L315), [`migrate.rs · pub fn switch(`](../../crates/cerag-catalog/src/migrate.rs#L285), [`gc.rs · pub fn collect`](../../crates/cerag-catalog/src/gc.rs#L50).

## 3.5 Overlays, freshness and catalogue metadata

`overlay` publishes a delta for working trees, pull requests and merge-queue entries. Similar paths share file segments with base generations. `freshness`, `canary` and `sample` compare observed source state with served data. Issue or review artefacts, packages, build or test records, and other evidence are attached through separate catalogue stores and layers.

### Overlay and metadata subcomponents

```mermaid
flowchart LR
  B["Base selection and Git delta"]
  M["Manifest patch, lexical mutation and tombstones"]
  G["Incremental graph and generation publication"]
  Q["PR and merge queue ref management"]
  F["Freshness watermarks and audit probes"]
  A["Issue, package and CI metadata"]
  Q -->|"target commit"| B
  B -->|"changes or control-driven rebuild"| M
  M -->|"adjusted snapshot"| G
  G -->|"served generation"| F
  Q -->|"related source-host metadata"| A
```

### Update an overlay view

```mermaid
flowchart TD
  A["Resolve working tree, PR or merge-queue target"]
  B["Find base and collect changed paths"]
  C{"Control files changed?"}
  D["Reclassify and build replacement lexical layer"]
  E["Process changed files and tombstones only"]
  F["Apply manifest and compatible graph changes"]
  G["Flush and publish named overlay"]
  A -->|"target and workspace key"| B
  B -->|"delta"| C
  C -->|"yes"| D
  C -->|"no"| E
  D -->|"full lexical replacement"| F
  E -->|"lexical mutation"| F
  F -->|"immutable generation"| G
```

#### Working tree, commit overlay and queue reconciliation

```mermaid
sequenceDiagram
  participant C as Watch or queue CLI
  participant G as Git repository
  participant O as Overlay builder
  participant S as Segment and catalogue stores
  C->>G: select base and enumerate changes against target
  G-->>C: additions, modifications, deletes and raw object identities
  C->>O: update worktree or create a commit overlay
  alt classification inputs changed
    O->>O: re-evaluate files and use replacement layer
  else ordinary delta
    O->>O: reuse unchanged objects and mask old rows with tombstones
  end
  O->>S: sync layers then publish overlay ref
  opt merge queue reconciliation
    C->>S: update aggregate queue ref and prune departed entries
  end
  S-->>C: generation, stats and freshness metadata
```

#### Overlay pseudocode

```text
overlay_for(target, ref):
    base = select_compatible_base(target)
    edits = working_tree_diff_or_git_tree_diff(base.commit, target)
    if control_file_changed(edits):
        files = reclassify_target()
        lexical = replacement_shards(files)
    else:
        files = replace_changed_manifest_entries(base.root, edits)
        lexical = delta_shard_plus_tombstones(edits)
    graph = incremental_link_if_available(files)
    flush_segments_then_publish(ref, base, files, lexical, graph)
```

Source: [`overlay.rs · fn build_overlay`](../../crates/cerag-catalog/src/overlay.rs#L265), [`queue.rs · pub fn update_queue`](../../crates/cerag-catalog/src/queue.rs#L159), [`freshness.rs · pub fn watermark`](../../crates/cerag-catalog/src/freshness.rs#L136), [`sample.rs`](../../crates/cerag-catalog/src/sample.rs), [`artefact.rs`](../../crates/cerag-catalog/src/artefact.rs), [`store.rs`](../../crates/cerag-catalog/src/ci/store.rs).
