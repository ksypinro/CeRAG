# Architecture decision records

Every technology choice in `implementation-plan.md` Section 5.3 and every open decision D1 to D21 in
`requirement.md` Section 22 gets a record here.

## Process

1. Copy `0000-template.md` to `NNNN-short-title.md` with the next free number.
2. Fill it in with status `Proposed` and open a pull request.
3. The tech lead and the owners of affected crates review it. Accept by changing the status to
   `Accepted` and merging.
4. Records are never deleted. To change a decision, write a new record and mark the old one
   `Superseded by NNNN`.

## Index

| Number | Title | Status |
|---|---|---|
| [0001](0001-record-architecture-decisions.md) | Record architecture decisions | Accepted |
| [0002](0002-deployment-target.md) | Deployment target: local first, server second | Accepted |
| [0003](0003-implementation-language.md) | Implementation language: Rust for services, Python for evaluation | Accepted |
| [0004](0004-lexical-engine.md) | Lexical engine: in-process index, Zoekt evaluated for server mode | Accepted |
| [0005](0005-code-hosts.md) | Code hosts at first release: GitHub and GitLab | Accepted |
| [0006](0006-tenancy.md) | Tenancy: single organisation first, multi-tenant isolation designed in | Accepted |
| [0007](0007-pilot-repositories.md) | Pilot repositories | Proposed |
| [0008](0008-trace-logging.md) | Trace logging and retention policy | Accepted |
| [0009](0009-licence.md) | Licence of CERAG | Accepted (MIT) |
| [0010](0010-mcp-revision.md) | MCP revisions: 2026-07-28 target, 2025-11-25 minimum | Accepted |
| [0011](0011-git-access.md) | Git access: the hardened `git` binary first, gitoxide later | Accepted |
| [0012](0012-segment-encoding.md) | Segment encoding: versioned header, postcard body, zstd compression | Accepted |
| [0013](0013-parser-isolation.md) | Parser isolation: worker processes with resource limits and a seccomp denylist | Accepted |
| [0014](0014-lexical-index.md) | Lexical index: in-house trigram and BM25F shards in the segment store | Accepted |
| [0015](0015-mcp-sdk.md) | MCP protocol layer: the official Rust SDK (`rmcp`) | Accepted |
| [0016](0016-local-daemon.md) | Local daemon: one per user over a Unix socket, a separate background indexer, minisign updates | Accepted |
| [0017](0017-link-step.md) | The link step: syntactic resolution with tiers, memoised queries with early cutoff | Accepted |
| [0018](0018-vector-store.md) | Vector store: in-house int8 scan with rescoring, usearch HNSW above 500,000 vectors, pgvector for servers | Accepted |
| [0019](0019-local-sandbox.md) | Local sandbox: our own Rust drivers on Seatbelt and bubblewrap, following Anthropic's sandbox runtime | Accepted |
| [0020](0020-server-sandbox.md) | Server sandbox: Firecracker microVMs with the jailer, gVisor without KVM, hardened containers in development | Accepted |
