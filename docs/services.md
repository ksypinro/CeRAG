# Schemas, services and framework links

Run `cerag graph services --ref HEAD` after indexing a commit. The command publishes
a same-commit service attachment. The graph uses the attachment with its static,
precise and runtime evidence. Use `cerag graph ID --relation services` to follow
service, binding, configuration, table and test support links out of an entity.
Use `service_users` to follow them in. These relations include inferred links by
default. Use `cerag explain edge FROM TO` to inspect the matching rule, tier,
extractor version and evidence location.

## Schemas

| Format | Indexed entities |
| --- | --- |
| OpenAPI JSON and YAML | HTTP operations by `operationId` or method and path, plus named schemas |
| Protocol Buffers | Package-qualified RPCs, request and response message bindings, message and enum declarations |
| GraphQL SDL | Named types and query, mutation and subscription fields |
| AsyncAPI JSON and YAML | Channel operations, local channel references, named messages and types |

A committed OpenAPI or AsyncAPI operation can declare `x-cerag-handler` and
`x-cerag-clients` with repository symbol IDs. These annotations produce an
`inferred` declaration with rule `schema_declaration`. An HTTP link reaches
`resolved` when a recognized literal client call matches the schema method and
path and a unique code registration corroborates the declared handler.
Precedence applies at that call site. Other calls in the same function can
still match by route or topic. For example, a Python client and a Go handler can both bind to one
operation in a checked-in schema.

For clients without a resolved schema binding, a literal HTTP method and
path or literal topic can match a unique server or subscriber. The tier is
`inferred`. Ambiguous registrations are skipped. Strings in a declaration
can be evidence about code structure before any service has run.

## Versioned framework rules

| Language | Plugin | Supported registration |
| --- | --- | --- |
| Python | Flask | Literal method and route decorators with a following definition |
| JavaScript and TypeScript | Express | Literal HTTP method and path with a named handler |
| Java | Spring | Literal method mapping annotation with a following method |
| Go | net/http | Literal `http.HandleFunc` patterns, including the Go method prefix |
| Rust | axum | Literal `route` calls with a named handler and verb constructor |

These version 2 plugins check parser occurrences and known imports, receiver
bindings and handler bindings where applicable. Comments and strings alone supply
no registration evidence. Each edge records its rule's extractor identity and
version. Rebuild service attachments created before this review.
Other service rules recognize named GraphQL resolver maps, common gRPC
registration and stub names, selected scheduler and command decorators, Clap
entry points and literal publisher and subscriber calls on typed NATS parameters. Pytest parameter names
link to visible fixtures. Literal Python patch and Jest mock targets link to
indexed symbols or files. Static resolved calls link a test to shared helpers.

Table definitions from SQL migrations link to matching literal raw queries and
recognised ORM table declarations. Unique native declaration names can link to
C or C++ implementations at the inferred tier. [Project configuration keys](projects.md)
supply definitions for configuration readers. Literal environment lookups and
feature flag guards can also supply a key and its reader.

Coverage is limited to the supported source forms. Project boundaries, composed
route prefixes, interpolated identifiers, remote references, generated stubs
without a known identity, dynamic registrations, broader DI and ORM rules and
additional frameworks remain open. Extractors read bounded eligible committed files.
