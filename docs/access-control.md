# Identity, permissions and tenancy (BP-24)

The shared index is exactly as visible as the code it came from: for every user, every tenant and
every derived item.

Code:
- `crates/cerag-authz`: tokens, identities, mirrored permissions, read scopes, the audit log, limits,
  pseudonyms and tool pins.
- `crates/cerag-mcp/src/auth.rs`: MCP over HTTP as an OAuth 2.1 resource server.
- `crates/cerag-tools/src/engine.rs`: the one place a call picks its repository.
- `crates/cerag-server/src/{pipeline,pg,governance,resource}.rs`: permission mirroring, the Postgres
  stores, deletion and retention, and assembly from the server configuration.

## Authentication (SEC-020, TOOL-044, SEC-084)

`cerag mcp --http ADDR --config server.toml` serves MCP over HTTP with the configuration's `[auth]`
section. Without it, only loopback addresses are served.

**Every request to `/mcp` needs a bearer token** in the `Authorization` header. There is no
anonymous access. A token is accepted only when:
- its algorithm is asymmetric (RS256, PS256, ES256, ES384 or EdDSA; never `none` or HMAC);
- its signature verifies with a key from the issuer's own key set, found through the issuer's
  RFC 8414 metadata, which must name the same issuer, or from a configured file;
- `iss` is a configured issuer, exactly;
- `aud` names this resource;
- it has not expired and is already valid, within a leeway;
- it carries the required scope (`cerag.read`);
- its client is identified by a Client ID Metadata Document (an `https` URL), and is on the allowed
  list when there is one.

Tokens in the URL are refused.

**Refusals** follow RFC 6750 and RFC 9728:
- `401` with `WWW-Authenticate: Bearer resource_metadata="…/.well-known/oauth-protected-resource/mcp"`;
- `403 insufficient_scope`;
- `429` with `Retry-After`.

The metadata document names the trusted authorization servers. Dynamic client registration is a
setting of the authorization server; CERAG neither offers nor needs it.

**Tokens are never forwarded.** The HTTP layer removes the `Authorization` header before anything
else sees the request. The identity it builds has no token field. A token minted for CERAG is refused
by any other resource, because of its audience.

**Identities.** A token becomes one of three things:
- **A user**, with a login per code host, taken from configured claims or from the subject.
- **A service**, whose client ID is configured with an explicit list of repositories.
- **An operator** (configured subjects), who sees no repository content without a break-glass grant.

## Permission mirroring (SEC-021, SEC-024, SEC-028)

The code host is the source of truth. For each repository, the pipeline stores its visibility and
the logins that may read it, as the host reports them:
- **GitHub:** collaborators with at least read access, including through teams and the
  organisation's base permission. For `internal` repositories, the organisation's members too.
- **GitLab:** members with Reporter access or above, inherited memberships included. `internal`
  means every signed-in user of the instance.

A fork has its own permissions. A repository not yet mirrored is readable by nobody.

**What keeps the mirror current:**

| Trigger | Work | Priority |
|---|---|---|
| `member` event, `team` event naming a repository, GitLab project membership hooks | re-read that repository | highest |
| `membership`, `organization` or `team` events naming only an organisation; GitLab group membership hooks | re-read every mirrored repository of that owner | highest |
| `repository` events: `publicized`, `privatized`, `edited`, `transferred`; GitLab `project_update` | re-read, then reconcile | highest |
| Reconciliation, every `reconcile_secs` (at most 3600 with `[auth]`) | re-read every configured and every mirrored repository | backfill |
| A repository the host no longer shows (`404`) | readable by nobody until a deletion event or an administrator acts | — |

**Read scopes.** Each call carries the set of repositories its caller may read.
- **Caching.** A user's set is reused while the permission store is unchanged, for at most
  `cache_secs` (30 seconds by default). A mirrored change applies on the very next call.
- **Sensitive repositories** (`[auth] sensitive`) are also checked with the host on every call, and
  the answer is trusted for `live_check_secs`. If the host cannot be reached after that, access is
  denied (fail closed).
- **Store failures.** If the permission store cannot be read, the scope is empty.

## Enforcement (SEC-022, SEC-026, RET-044)

A call works on exactly one repository, and the engine picks it from the caller's scope before any
index is opened. The repository comes from the tool's `repo` argument, or from the connection
(`/mcp?repo=NAME` or `X-Cerag-Repo`), or is the first readable one.
- **An unreadable repository** gives the same error as one that does not exist. Only readable names
  are listed as accepted. Filesystem paths are not accepted on servers.
- **Derived data inherits the permission** of its repository: results, symbol and file counts,
  graph edges, context packs, artefacts, cursors. Everything comes from the one resolved repository,
  so nothing is filtered after top-k: unreadable content is never read at all.
- **Cross-repository edges.** None exist yet (federation is BP-26). When they arrive, the rule is
  that both ends must be in scope.
- **Run bundles** of the flight recorder are turned off on an authenticated server: they would copy
  repository content outside the permission model.

**Repository selection.** Most tools take no `repo` argument, which keeps the core profile within
its budget. On a server that serves several repositories, a client picks one per connection.

## Tenancy (SEC-023)

Each tenant has:
- **its own Postgres schema** (`cerag_t_<id>`), and every connection's `search_path` names only that
  schema: a tenant is chosen by choosing its namespace, not by a filter;
- **its own object prefix** (`tenants/<id>/`);
- **its own data key**, wrapped by its KEK (BP-22);
- **its own cache directory**.

A query node serves one tenant, with that tenant's authorization servers and audience, so another
tenant's tokens are refused at the door.

## Governance (SEC-060, SEC-063, SEC-064, SEC-067, ING-047, INC-034)

**Classification.** Everything CERAG stores about a repository has that repository's classification
and permission:

| Data | Where | Classification |
|---|---|---|
| Generations, refs, ref history, observations, overlays | catalogue | the repository's |
| Segments: files, symbols, graph, lexical index (embeddings from BP-29) | object storage, cache | the repository's, encrypted with the tenant key |
| Pull requests, issues, comments, reviews | catalogue | the repository's; each entry also has its author's trust class |
| Mirrors | pipeline volume | the repository's |
| Permissions, grants | catalogue | tenant metadata |
| Audit records | catalogue | tenant metadata: no query text, no content, no logins in permission records |

**Deletion.**
- **Triggers.** A `repository` `deleted` event, an installation losing a repository, a GitLab
  `project_destroy`, or `cerag server delete repo NAME --yes`.
- **What goes at once.** The repository's generations, refs, history, observations, overlays,
  artefacts, permissions and mirror are deleted when the deletion is handled.
- **What goes later.** Segments that only the repository used are reclaimed by the next garbage
  collection (a daily CronJob).
- **Report.** A deletion report counts what went, and it is audited.
- **Tenants.** `cerag server delete tenant --yes --audit-export FILE` exports the audit log, deletes
  every object under the tenant's prefix (its wrapped data key included, so any copy elsewhere is
  unreadable), its cache and mirrors, and drops its schema.

**Retention** (`[retention]`, applied by `cerag server gc`), in days, `0` keeping forever:

| Data | Default |
|---|---|
| Observations | 30 |
| Ref history | 365; each ref's newest entry is kept |
| Overlays not updated | 30 |
| Closed pull requests and issues | kept |
| Generations | `[gc] keep` and `grace_secs` |
| Logs and traces | the log pipeline's own retention |

**Pseudonyms.** With `[governance] pseudonym_key_env`:
- **What changes.** Artefact authors are stored as `user-<10 characters>`, a keyed HMAC of the login.
  Tool output shows commit, blame, symbol-change and personal owner identities the same way.
- **Ownership questions still work.** The same person always gets the same pseudonym, and an
  `author` filter is mapped through the same function.

## Audit (SEC-070 to SEC-073)

**What is recorded:**
- every tool call: actor, client, run ID, tool, argument *names*, repository served, outcome, result
  count;
- every refused request;
- every permission change (counts of readers and revocations, not logins);
- every deletion, with its report;
- every break-glass grant, use and revocation.

**Where.** In the tenant's catalogue: an append-only table. Triggers refuse `UPDATE`, `DELETE` and
`TRUNCATE`.

**Tamper evidence.** Each record's hash covers the previous record's hash, so changing, removing or
reordering a record breaks every hash after it.
- `cerag server audit verify` checks the chain.
- `cerag server audit export` writes JSON Lines for a security monitoring system.

**Run IDs** come from `X-Cerag-Run-Id`, or one is made per request.

**Alerts** are structured log lines with target `cerag::alerts`:
- rate limits reached;
- an identity that keeps naming repositories it cannot read (scraping or probing);
- break-glass use;
- live checks failing;
- the permission store or audit log failing.

**Limits.** Calls are limited per identity and per tenant (`[auth.limits]`, 600 and 6,000 a minute by
default).

## Break-glass (SEC-027)

```bash
cerag server break-glass grant --config FILE --operator ISSUER#SUBJECT --reason INC-123 --approved-by NAME --ttl 3600 --repo github.com/acme/shop
```

- **Limits.** A grant lasts at most a day, covers named repositories (or all), and can be revoked.
- **Auditing.** Every call made under it is audited as `breakglass.use` and raises an alert.
- **Otherwise.** Operators read nothing.

## Least privilege (SEC-011)

The read App needs these permissions:
- **Repository:** contents, metadata, pull requests, issues and checks, all read.
- **Organisation:** members, read. This lists organisation members for `internal` repositories, and
  needs a GitHub App installed on the organisation.

The App has no write permissions. The separate write App is BP-45.

## Third-party MCP servers (SEC-082)

`cerag_authz::pins` hashes a server's tool definitions and compares the hash with the one a person
approved. On any change it withholds the tools and names the tools added, removed and modified.
Third-party descriptions and outputs are trust class `X`. No third-party server is consumed yet; the
agent phases will route their integrations through this check.

## Evidence

| Claim | Evidence |
|---|---|
| Parity: for 6 users, a service and an operator (without and with a grant), every one of the 16 tools on each of 6 repositories answers exactly what the host allows. Covers private repositories, team access, public, internal, a private fork, and another organisation. Allowed repositories are served with nothing from any other; refused ones answer exactly as a missing repository. 864 checked calls (plus a missing-repository baseline and a default call for every caller and tool), 0 leaks | `crates/cerag-server/tests/parity.rs` `every_tool_answers_exactly_what_the_host_allows` |
| Revocation over HTTP, from the host change to a refused call: 43 ms through a `member` event; 1.6 s through reconciliation every 2 seconds (targets 5 and 60 minutes) | `revocation_is_timed_end_to_end` |
| No token, a foreign issuer, another resource's audience, a forged signature, a token in the URL: all refused; resource metadata served | `unauthenticated_and_cross_tenant_requests_are_refused` |
| Unreadable repositories look like missing ones in every tool; local mode reads everything; pseudonyms in output | `crates/cerag-tools/tests/scope.rs` |
| Events, reconciliation, visibility changes, team and organisation membership, forks; deletion; live checks failing closed; pseudonymised artefacts | `crates/cerag-server/tests/permissions.rs` |
| Token validation: algorithms, keys, issuer, audience, times, types, tampering; discovery from the issuer's own metadata | `crates/cerag-authz/src/token.rs` |
| On Postgres over TLS: permissions and grants; the audit chain under concurrent writers, with updates, deletes and truncation refused; tenants in separate schemas; purge; retention | `crates/cerag-server/tests/pg_conformance.rs` |

All of this ran against the fake GitHub (GitLab's REST shape through canned answers), not a real
installation; the parity suite on pilot repositories (D12) is the real measure.
