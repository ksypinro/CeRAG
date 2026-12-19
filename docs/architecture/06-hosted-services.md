# 6. Low-level design · Hosted services

The hosted topology adds a connector boundary, asynchronous ingestion, tenant-specific catalogue and segments, and authenticated query services. Independently deployed services use their configured repository mirrors and storage namespaces.

[Architecture index](README.md)

## 6.1 Connectors, webhook gateway and event pipeline

`cerag-connectors` normalizes GitHub and GitLab events, permissions, refs, issues, reviews and CI. `cerag-server` accepts authenticated deliveries, journals work through a bus, then coordinates mirrors, indexing, catalogue updates and reconciliation.

### Hosted ingestion subcomponents

```mermaid
flowchart LR
  C["GitHub and GitLab connectors and bounded HTTP clients"]
  G["Webhook Gateway"]
  B["Bus trait, JetStream and MemoryBus"]
  R["Router and priority queues"]
  W["Fetch, index, overlay, artefact and access workers"]
  O["Scheduled reconciliation, health and poison handling"]
  S["Mirrors, catalogue and segment store"]
  C -->|"delivery validation and normalization"| G
  G -->|"deduplicated events"| B
  B -->|"acknowledged event stream"| R
  R -->|"typed priority work"| W
  W -->|"refresh source-host inputs"| C
  W -->|"update mirrors, index and permissions"| S
  O -->|"refill missing or stale work"| R
```

### Route and process a host event

```mermaid
flowchart TD
  A["Validate webhook host, content and connector credentials"]
  B{"Delivery accepted?"}
  C["Reject invalid or acknowledge duplicate"]
  D["Publish normalized event and route work classes"]
  E{"Fetch needed?"}
  F["Refresh mirror and enqueue dependent work"]
  G{"Work current and admissible?"}
  H["Supersede, defer or retire as appropriate"]
  I["Apply index, overlay, artefact, access or deletion"]
  J["Acknowledge success or retry and record poison"]
  A -->|"event admission"| B
  B -->|"no or duplicate"| C
  B -->|"yes"| D
  D -->|"route"| E
  E -->|"fetch first"| F
  E -->|"direct work"| G
  F -->|"follow-up"| G
  G -->|"stale, paused or pressure controlled"| H
  G -->|"yes"| I
  I -->|"work result"| J
```

#### Webhook through mirror fetch and generation publication

```mermaid
sequenceDiagram
  participant H as Git host
  participant G as Webhook gateway
  participant B as Bus
  participant W as Pipeline workers
  participant C as Catalogue and CAS
  H->>G: delivery with host-specific headers and payload
  G->>G: verify and normalize
  G->>B: publish delivery if new
  G-->>H: acceptance or refusal
  B->>W: event to router and per-priority consumers
  W->>H: required fetch, permissions or artefacts
  W->>W: check coalescing target and quota
  alt current push or pull request
    W->>C: run ingestion, lexical-first bulk path or overlay
  else access or repository removal
    W->>C: refresh scope or forget derived state
  else issue or review update
    W->>C: upsert current typed artefact
  end
  W->>B: ack or schedule bounded retry
```

#### Reconciliation and operational checks

```mermaid
sequenceDiagram
  participant T as Periodic job
  participant H as Connector and mirror
  participant C as Catalogue
  participant B as Work queue
  participant O as Operations
  T->>H: observe current branches, reviews and permissions
  T->>C: compare ref observations, overlay state and access data
  T->>B: enqueue missing and changed work
  O->>C: run watermarks, audit samples and canaries
  opt exhausted job or regression
    O->>C: record poison or alarm and expose admin status
  end
```

Routed work goes to one of five priority streams, highest first: interactive (permission changes and pull requests being queried now), pull request, default branch, other branches, and backfill (reconciliation, issues and re-indexing). Workers consume each stream separately.

#### Event processing pseudocode

```text
receive_webhook(host, headers, bytes):
    delivery = connector(host).validate_and_decode(headers, bounded(bytes))
    return bus.publish_once(delivery.id, delivery.event)

route(event):
    match event:
        push_to_untracked_ref_or_over_quota: no work
        push_with_all_zero_sha: drop_ref                    # branch deleted, branch priority
        push: observe(ref, commit); order(fetch, index)     # default branch or branch priority
        pull_request_change: order(fetch, overlay) + artefact
        pull_request_close: close + artefact
        issue_or_discussion_change: artefact                # backfill priority
        repository_or_membership_change: access_and_optional_reconcile
        repository_removed: forget                          # interactive priority

process(work):
    if superseded_by_mirror_head(work): acknowledge_without_rebuilding()
    else if deferred_by_policy_or_pressure(work): retry_later()
    else:
        result = run_work(work)
        acknowledge_or_retry_with_backoff_and_poison_record(result)
```

Source: [`lib.rs`](../../crates/cerag-connectors/src/lib.rs), [`github.rs`](../../crates/cerag-connectors/src/github.rs), [`gitlab.rs`](../../crates/cerag-connectors/src/gitlab.rs), [`gateway.rs · pub fn receive(`](../../crates/cerag-server/src/gateway.rs#L74), [`pipeline.rs · pub enum Priority`](../../crates/cerag-server/src/pipeline.rs#L56), [`pipeline.rs · pub fn route(`](../../crates/cerag-server/src/pipeline.rs#L679), [`pipeline.rs · pub fn work_once(`](../../crates/cerag-server/src/pipeline.rs#L888), [`jetstream.rs`](../../crates/cerag-server/src/jetstream.rs), [`ops.rs · pub fn watch_every(`](../../crates/cerag-server/src/ops.rs#L342).

## 6.2 Identity, tenant access and audit

`cerag-authz` defines token, identity, authorization, path audience, rate-limit, pin, pseudonym and audit contracts. The hosted Postgres catalogue implements permission state and audit storage. Configured sensitive repositories can require a current host-side access check. Requests see an audience-specific index where path restrictions apply.

### Authorization subcomponents

```mermaid
flowchart LR
  I["Issuer discovery, token validation and identity mapping"]
  A["ACL mirror, per-caller scope and sensitive repository check"]
  P["Path rules, audiences and index selection"]
  L["Rate limits and operational grants"]
  T["Tenant storage and authorization records"]
  U["Audit chain, pseudonyms and compliance evidence"]
  I -->|"authenticated user, service or operator"| A
  A -->|"read ACL and version"| T
  A -->|"derive permitted paths and audience"| P
  L -->|"admit scoped requests or grants"| A
  P -->|"record access outcomes"| U
  T -->|"query audit and compliance evidence"| U
```

### Resolve caller authorization and choose storage scope

```mermaid
flowchart TD
  A["Validate service request and create scoped identity"]
  B{"Identity, required scope and quota permit request?"}
  C["Return refusal and audit outcome"]
  D["Resolve repository access via ACL, grant and applicable live checks"]
  E{"Repository allowed?"}
  F["Resolve path audience and scoped generation"]
  G["Execute permitted operation and record result"]
  A -->|"identity"| B
  B -->|"no"| C
  B -->|"yes"| D
  D -->|"current ACL scope"| E
  E -->|"no or unavailable"| C
  E -->|"yes"| F
  F -->|"available and in scope"| G
  F -->|"audience index unavailable"| C
```

#### Authenticate and authorize a hosted read

```mermaid
sequenceDiagram
  participant H as HTTP MCP
  participant I as Token validator
  participant A as Access resolver
  participant P as AuthzStore and live checker
  participant E as Scoped engine
  participant U as Audit log
  H->>I: validate bearer and map identity
  I-->>H: typed identity
  H->>A: request read scope
  A->>P: check ACL version, service lists and applicable live permission
  P-->>A: readable repository and audience scope
  alt request in scope
    A->>E: select scoped generation and enforce allowed paths
    E-->>H: scoped response
  else denied or unavailable
    A-->>H: typed refusal
  end
  H->>U: append access outcome without input secrets
```

#### Permission revocation, audience reindex and compliance

```mermaid
sequenceDiagram
  participant H as Code host or operator
  participant P as Permission pipeline
  participant C as Tenant catalogue
  participant R as Resolver
  participant A as Compliance job
  H->>P: refresh permissions or change path rules
  P->>C: update versioned ACL or build audience views
  R->>C: invalidate prior scope after state change
  opt controlled operator grant
    H->>C: create, inspect or revoke time-bounded grant with evidence
  end
  A->>C: read control state, grants and audit chain
  A->>A: build scoped compliance outputs and verify manifest
```

#### Authorization pseudocode

```text
authorize(request):
    caller = validate_token_and_identity(request)
    rate_limits.admit(caller)
    acl = current_mirrored_scope_or_empty(caller)
    scope = apply_service_lists_grants_and_sensitive_host_checks(acl)
    repo = select_visible_repo_or_return_generic_refusal(scope, request.repo)
    if scope.has_path_rules(repo):
        return require_matching_audience_HEAD_index(repo, scope.audience)
    return repository_scope(repo)

on_permissions_update(repo, host):
    commit_new_acl_version(host.read_permissions(repo))
    reconcile_audience_bases_if_needed(repo)
    audit_refresh(repo)
```

Source: [`token.rs`](../../crates/cerag-authz/src/token.rs), [`access.rs`](../../crates/cerag-authz/src/access.rs), [`acl.rs`](../../crates/cerag-authz/src/acl.rs), [`paths.rs`](../../crates/cerag-authz/src/paths.rs), [`audit.rs`](../../crates/cerag-authz/src/audit.rs), [`resource.rs · pub fn resolver(`](../../crates/cerag-server/src/resource.rs#L105), [`compliance.rs · pub fn gather(`](../../crates/cerag-server/src/compliance.rs#L249).

## 6.3 Postgres, object segments and lifecycle jobs

The server opens a tenant-scoped `PgCatalog` and a `SegmentStore` backed by S3-compatible object storage or configured local storage. Store wrappers select tenant scope and apply at-rest encryption. PostgreSQL migrations, storage GC, key lifecycle, and deletion or retention jobs are operator entry points with distinct effects.

### Server persistence subcomponents

```mermaid
flowchart LR
  C["ServerConfig, TLS and tenant binding"]
  P["PgCatalog, schema, metadata and audit tables"]
  S["S3 or configured local segment storage"]
  K["KMS interface, wrapped keys and encrypted store"]
  A["Catalogue migration, backup and restore"]
  G["Key rotation, retention, deletion and GC jobs"]
  C -->|"tenant credentials and migrations"| P
  C -->|"scoped key configuration"| K
  K -->|"authorized encrypted objects"| S
  P -->|"consistent catalogue metadata"| A
  S -->|"referenced segments for restore"| A
  G -->|"key lifecycle"| K
  G -->|"retained refs, records and deletion state"| P
```

### Store, retrieve and retire tenant data

```mermaid
flowchart TD
  A["Resolve configured tenant catalogue and segment store"]
  B{"Operation is read, write or governance?"}
  C["Fetch matching generation and verify segment on open"]
  D["Seal and flush segment then transactionally publish ref"]
  E["Verify operator intent and applicable policy"]
  F["Retain, rotate, rewrap, re-encrypt or delete by selected job"]
  G["Return typed result and emit audit or job evidence"]
  A -->|"tenant context"| B
  B -->|"read"| C
  B -->|"write"| D
  B -->|"governance"| E
  E -->|"approved operation"| F
  C -->|"read outcome"| G
  D -->|"commit or conflict"| G
  F -->|"lifecycle report"| G
```

#### Hosted publish and query storage

```mermaid
sequenceDiagram
  participant W as Pipeline worker
  participant K as Tenant store wrapper
  participant S as Object store
  participant C as Postgres catalogue
  participant Q as Query node
  W->>K: write typed segment for current tenant
  K->>S: store encrypted immutable object
  W->>C: transactionally publish generation and ref version
  Q->>C: resolve visible generation
  Q->>K: load referenced segment
  K->>S: fetch scoped object or cache entry
  K-->>Q: validated payload or typed availability error
```

#### Tenant maintenance jobs

```mermaid
sequenceDiagram
  participant O as Operator
  participant G as Server job
  participant P as Tenant catalogue
  participant S as Object and key store
  O->>G: select authorized maintenance action
  alt rotate or rewrap keys
    G->>S: update wrapped key ring and optionally re-encrypt existing objects
  else GC or retention
    G->>P: resolve live refs, pins and indexed retention rules
    G->>S: reclaim unreferenced objects after policy grace
  else repository or tenant deletion
    G->>P: revoke access and remove derived catalogue state
    G->>S: remove eligible derived objects and associated namespaces
  end
  G-->>O: auditable outcome and remaining work
```

#### Hosted storage pseudocode

```text
hosted_publish(tenant, generation, ref):
    store = tenant_segment_store(tenant)
    for segment in generation.new_data: store.put(segment)
    store.flush()
    return pg_catalog(tenant).publish(generation, ref, expected_ref_version)

maintenance(tenant, operation):
    verify_config_matches_catalogue(tenant)
    if operation is rotation: update_wrapped_key_ring_and_report()
    if operation is gc: mark_live_refs_then_collect_with_grace()
    if operation is deletion: revoke_then_purge_in_scope_and_record()
```

Source: [`config.rs`](../../crates/cerag-server/src/config.rs), [`pg.rs`](../../crates/cerag-server/src/pg.rs), [`s3.rs`](../../crates/cerag-server/src/s3.rs), [`crypt.rs`](../../crates/cerag-server/src/crypt.rs), [`governance.rs · pub fn delete_tenant(`](../../crates/cerag-server/src/governance.rs#L94), [`server_cmd.rs`](../../crates/cerag-cli/src/server_cmd.rs).

## 6.4 Fleet coordination, federation and capacity

A query fleet assigns immutable lexical shard units to replica sets. The coordinator resolves permitted repository heads and fans out under a deadline. Query nodes independently recheck caller and unit scope, and caches apply memory and disk limits. Package metadata provides cross-repo and version-aware lookup. Federation tiering is available through the library. The node deployment is defined in Helm. Fleet admission consumes repository-level read scope. Audience-index selection is implemented in the MCP tool engine, and the fleet node's caller-supplied search prefix is a query restriction.

### Fleet subcomponents

```mermaid
flowchart LR
  F["Federation and package resolver"]
  P["Shard placement and tier map"]
  N["Query node and authenticated node transport"]
  C["Hot set, cold cache and per-repo segment namespace"]
  Q["Quotas, backpressure and residency"]
  B["Bulk classifier and capacity model"]
  F -->|"resolve units and owners"| P
  P -->|"send work to primary or replica"| N
  N -->|"scoped memory, disk or origin read"| C
  F -->|"scope, caps and placement constraints"| Q
  B -->|"index estimates and load control"| Q
  C -->|"results and missing-unit metadata"| F
```

### Execute a bounded federated search or cross-repository query

```mermaid
flowchart TD
  A["Intersect requested scope with readable repositories"]
  B["Enumerate published HEAD units or package candidates"]
  C["Apply tier, path prefix, residency and quota constraints"]
  D["Dispatch shard work under shared deadline"]
  E{"Node can authorize and serve unit?"}
  F["Retry eligible replica or mark missing unit"]
  G["Load through scoped memory, disk or object storage"]
  H["Merge global top k and attach partial or cold counts"]
  A -->|"permitted repositories"| B
  B -->|"relevant units"| C
  C -->|"bounded placement plan"| D
  D -->|"request"| E
  E -->|"no or timed out"| F
  E -->|"yes"| G
  F -->|"omitted if retry fails"| H
  G -->|"completed results"| H
```

#### Sharded fan-out and cache hierarchy

```mermaid
sequenceDiagram
  participant Q as Fleet caller
  participant F as Federation
  participant N as Query node
  participant C as Cold tier
  participant S as Tenant catalogue and objects
  Q->>F: query, explicit scope and optional path prefix
  F->>S: obtain HEAD generation and permitted units
  loop parallel units within deadline
    F->>N: dispatch to owner with scoped identity
    N->>S: verify scope and generation shard identity
    N->>C: read decoded shard or sealed disk entry
    opt cache miss
      C->>S: fetch and validate authorized object
    end
    N-->>F: scored rows or failure
    opt owner unavailable
      F->>N: retry another eligible owner
    end
  end
  F-->>Q: merged top k, omissions and cold or partial counts
```

#### Package federation and skew reporting

```mermaid
sequenceDiagram
  participant T as Caller
  participant F as Federation
  participant P as Package catalogue
  participant G as Permitted graph view
  T->>F: resolve symbol provider or find package usages
  F->>P: resolve published ecosystem, package and requested version
  P-->>F: matching or nearest indexed version
  F->>G: retrieve dependency declarations, import sites or definitions in scope
  G-->>F: evidence with repository and commit identities
  F-->>T: citations and optional version skew
```

#### Fleet pseudocode

```text
federated_search(request):
    repos = intersect_readable_scope(request.identity, request.repos)
    units = eligible_units(generation_heads(repos), request.path_prefix, tier_policy)
    for unit in parallel_with_deadline(units):
        result = first_success_from_primary_then_replica(unit, caller_identity)
        collect(result_or_missing_unit)
    return global_top_k_with_partial_and_cold_counts()

node_search(unit, caller):
    require_current_permission_and_validate_unit_ownership(unit, caller)
    shard = cold_cache.read(unit.repo, unit.key)
    hits = lexical_or_symbol_search(shard, request.query)
    return restrict_to_requested_prefix_and_limit(hits, request)
```

Source: [`fanout.rs · pub fn search_under(`](../../crates/cerag-server/src/fleet/fanout.rs#L406), [`fanout.rs · pub fn resolve_reference(`](../../crates/cerag-server/src/fleet/fanout.rs#L543), [`shard.rs · pub fn owners(`](../../crates/cerag-server/src/fleet/shard.rs#L129), [`node.rs`](../../crates/cerag-server/src/fleet/node.rs), [`cold.rs · pub fn load`](../../crates/cerag-server/src/fleet/cold.rs#L264), [`quota.rs`](../../crates/cerag-server/src/fleet/quota.rs), [`tier.rs`](../../crates/cerag-server/src/fleet/tier.rs).

## 6.5 Hybrid segment reuse

Hybrid mode exports eligible per-file objects for an immutable reviewed base. The client asks for them under current repository access. The snapshot service validates a short-lived, single-use challenge and the matching local-file evidence. The local indexer reuses validated objects and still builds its own manifest, lexical shards and graph.

### Hybrid subcomponents

```mermaid
flowchart LR
  P["Trusted snapshot publisher and eligibility selection"]
  S["Tenant-specific immutable snapshot"]
  H["Hybrid HTTP challenge and redemption"]
  A["Current repository access resolver"]
  C["Client local-file proof and segment validation"]
  L["Local CAS and later ingestion"]
  P -->|"provision opaque metadata and eligible objects"| S
  C -->|"request challenge and scoped redemption"| H
  H -->|"current access check"| A
  H -->|"verify match and locate scoped objects"| S
  H -->|"approved entries"| C
  C -->|"validate and import matching segments"| L
```

### Publish or pull reusable local segments

```mermaid
flowchart TD
  A["Select tenant, repository and generation"]
  B{"Produce eligible snapshot or redeem client request?"}
  C["Export eligible file objects and opaque metadata"]
  D["Authorize repository and issue short-lived challenge"]
  E["On redemption, reauthorize and consume challenge"]
  F{"Local file matches eligible snapshot entry?"}
  G["Return matching objects for client validation"]
  H["Omit invalid, denied or missing entries"]
  A -->|"operation"| B
  B -->|"publish"| C
  B -->|"pull"| D
  D -->|"redemption"| E
  E -->|"admitted"| F
  E -->|"refused"| H
  F -->|"yes"| G
  F -->|"no"| H
```

#### Reuse objects under current access and file identity

```mermaid
sequenceDiagram
  participant U as Local client
  participant H as Hybrid service
  participant A as Access resolver
  participant S as Snapshot
  participant C as Local CAS
  U->>H: challenge for repository and generation
  H->>A: verify current caller scope
  H-->>U: issue a scoped challenge
  U->>H: redeem challenge with bounded set of local file claims
  H->>A: reauthorize current access
  H->>S: consume challenge and validate eligible matches
  H-->>U: approved sealed segment entries
  U->>C: validate and store accepted objects for future local indexing
```

#### Hybrid pseudocode

```text
publish_hybrid(base):
    files = filter_by_publication_eligibility(base.manifest)
    return immutable_private_snapshot(base.tenant, base.repo, base.generation, files)

redeem(request, caller):
    require_current_read_scope(caller, request.repository)
    challenge = consume_bound_unexpired_challenge(caller, request.generation)
    return only_eligible_matching_objects(challenge, request.claims)

import_locally(reply):
    for object in validate_returned_entries(reply):
        local_cas.put_verified(object)
```

Source: [`hybrid_cmd.rs · fn publish(`](../../crates/cerag-cli/src/hybrid_cmd.rs#L55), [`hybrid.rs · async fn challenge(`](../../crates/cerag-server/src/hybrid.rs#L328), [`hybrid.rs · async fn redeem(`](../../crates/cerag-server/src/hybrid.rs#L335), [`hybrid-mode.md`](../../docs/hybrid-mode.md).
