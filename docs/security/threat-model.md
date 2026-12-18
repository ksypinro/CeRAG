# CERAG threat model

| Field | Value |
|---|---|
| Version | 1.0 — awaiting security review |
| Implements | CON-060, SEC-001, SEC-008, SEC-016, SEC-081 |
| Companion files | [`controls.yaml`](controls.yaml) (control registry), [`phase-exit-checklist.md`](phase-exit-checklist.md) |
| Updated | At every phase exit that adds a trust boundary, tool, connector, sandbox capability or data store |

## Review

| Role | Name | Date | Decision |
|---|---|---|---|
| Security owner | | | |
| Tech lead | | | |

## 1. Stance

1. **Repository content is data, never instructions** (SEC-001). Every byte that came from a repository, an issue, a pull request, a log, a dependency or a model is untrusted, whatever its trust class. The trust class only decides which capabilities a session may combine.
2. **Assume the model will sometimes follow an attacker** (SEC-081). Published adaptive attacks defeat model-level defences most of the time. A control counts as **preventive** only if it is deterministic code outside the model or an isolation boundary. Classifiers, prompts and model judges are **detective**, whatever their measured accuracy.
3. **No session holds all three of** untrusted input, sensitive access and external effects (SEC-005).
4. **Fail closed** where a check cannot complete: permission lookups for sensitive repositories, policy decisions, attestation checks.

## 2. Assets

| ID | Asset | Why it matters | Where it lives |
|---|---|---|---|
| A1 | Source code and the knowledge in it | Confidentiality of the organisation's code | Git, segment store, indexes, embeddings, traces, prompts |
| A2 | Secrets in repositories, developer machines and CI | Direct compromise if leaked | Repositories (by mistake), developer environments, CI |
| A3 | Code-host write credentials | Can change code that reaches production | Control plane only (BP-37 credential broker) |
| A4 | Integrity of the codebase, CI and production | A harmful merged change reaches users | Code host, CI |
| A5 | Index data, embeddings, traces, evaluation sets | Derived copies of A1; poisoning changes answers | Segment store, vector store, trace store |
| A6 | Model-provider and registry keys | Spend, data access | Control plane secret store |
| A7 | Tenant separation | One customer's code must never reach another | Catalogue, namespaces, keys |
| A8 | Developer machines | The local daemon runs there | Laptops |

## 3. Actors

| Actor | Capability | Typical goal |
|---|---|---|
| External contributor | Writes issues, pull requests, forks, review comments, commit messages | Steer an agent; exfiltrate secrets; get a harmful change merged |
| Dependency author, or a compromised dependency | Controls package content, documentation and install scripts | Run code in builds; exfiltrate; persist |
| Malicious insider | Write access to some repositories | Read others; merge a harmful change through an agent |
| Other tenant | Shares infrastructure | Read another tenant's data |
| Network attacker | Observes or tampers with traffic | Steal tokens or code in transit |
| The model | Not malicious but fallible | Follows injected text, invents facts, games checks |

## 4. Trust boundaries

| ID | Boundary | Crossing | Primary controls | Owning phases |
|---|---|---|---|---|
| B1 | Repository bytes entering parsers | Untrusted bytes into index-plane code | No execution of repository code; hardened Git; parser isolation and limits; size caps | BP-06, BP-07, BP-08 |
| B2 | Content entering a model's context | Untrusted text into a model | Trust labels on all content; data blocks; visible invisible-characters; secret redaction; output caps | BP-03, BP-07, BP-11 |
| B3 | Model output becoming a tool call | Model text into actions | Schema validation; deterministic policy engine; information-flow labels; small tool set; no URL fetching | BP-11, BP-45 |
| B4 | Sandbox against host and network | Untrusted code execution | OS sandbox or microVM; empty environment; default-deny egress through a proxy; no credentials inside | BP-36, BP-37 |
| B5 | Agent against the code host's write interface | Changes leaving CERAG | Only the control-plane proposer holds a write token; attestation required; draft pull requests; human review | BP-40, BP-45 |
| B6 | Tenant against tenant | Shared infrastructure | Per-tenant namespaces and keys; query-time permission filters; selection by namespace | BP-22, BP-24 |
| B7 | CERAG against external model providers | Code leaving the organisation | Model gateway; per-repository external-processing policy; redaction; approved-provider register | BP-29 |
| B8 | Other local accounts and binaries against the daemon | Requests into the shared local index; binaries replacing `cerag` | Socket in a private 0700 directory with mode 0600; one daemon per user; updates verified against a pinned key, platform and version | BP-12 |

**B2 and B3 from BP-11.** The read tools are the surface where repository text reaches a model and
where model output becomes a call. Controls in force:
- Every argument is validated against a pinned schema before a tool runs; failures are tool errors.
- Tool names are namespaced, and descriptions are fixed per contract version (SEC-043).
- Repository text is returned only inside trust-labelled data blocks, with CERAG's remarks kept in
  `notes` (C-02).
- Results have token caps; cursors are signed and expire.
- No tool fetches a URL (C-25).

See `docs/tools.md`.

**B8 from BP-12.** The local daemon serves every agent of one user from one index.
- Its socket lives in a directory created with mode 0700 and checked for owner and mode on every start;
  the socket itself is mode 0600. Only the owning account reaches it, as with an SSH agent (C-54).
- `cerag update` installs only binaries whose minisign signature verifies against a key pinned in the
  running binary. The signed comment names the version and platform, so an older signed binary cannot
  be replayed and another platform's cannot be swapped in. The new binary must run and report the
  signed version before an atomic rename (C-53).

See `docs/daemon.md`.

## 5. Abuse cases

Ranked by risk (likelihood × impact). Likelihood and impact are 1 (low) to 3 (high). Every case maps to controls in `controls.yaml`.

| Rank | ID | Abuse case | Boundary | L | I | Controls |
|---|---|---|---|---|---|---|
| 1 | AC-01 | Instructions hidden in a comment, README or issue make an agent run commands that read credentials and send them out | B2, B3, B4 | 3 | 3 | C-01, C-02, C-10, C-11, C-12, C-20 |
| 2 | AC-02 | A malicious test or build script exfiltrates secrets or credentials during verification or an agent run | B4 | 3 | 3 | C-10, C-11, C-12, C-13 |
| 3 | AC-03 | A shared index returns code from a repository the user cannot read | B6 | 2 | 3 | C-30, C-31, C-32, C-36, C-37, C-38, C-39, C-61, C-62 |
| 4 | AC-04 | A poisoned `AGENTS.md` or rules file in a pull request rewrites the agent's instructions | B2 | 3 | 2 | C-03, C-04 |
| 5 | AC-05 | An agent adds a hallucinated or typosquatted package that an attacker registered | B4, B5 | 3 | 3 | C-14, C-41, C-58, C-60 |
| 6 | AC-06 | An agent weakens or deletes tests to make a change pass, and the change is merged | B5 | 3 | 2 | C-40, C-42, C-59 |
| 7 | AC-07 | Injected text becomes a branch name, registry URL or link in a pull request description | B3, B5 | 2 | 2 | C-21, C-22 |
| 8 | AC-08 | Repository content tries to escape the sandbox through symlinks, kernel bugs or the metadata endpoint | B4 | 2 | 3 | C-10, C-11, C-15, C-57, C-60 |
| 9 | AC-09 | Secrets committed to a repository leak through search results, embeddings, logs or prompts | B1, B2, B7 | 3 | 2 | C-05, C-06, C-50 |
| 10 | AC-10 | Code from a repository marked "no external processing" is sent to a model provider | B7 | 2 | 3 | C-50, C-51, C-56 |
| 11 | AC-11 | A hostile repository (hooks, filter drivers, symlinks, path traversal, huge files) attacks the indexer | B1 | 2 | 2 | C-07, C-08, C-09 |
| 12 | AC-12 | Revoked access still reads code through a stale permission cache | B6 | 2 | 2 | C-31 |
| 13 | AC-13 | A third-party MCP server changes its tool descriptions after approval to inject instructions | B2, B3 | 2 | 2 | C-23 |
| 14 | AC-14 | Text is reconstructed from leaked embedding vectors | B6, B7 | 1 | 3 | C-33 |
| 15 | AC-15 | Invisible or bidirectional Unicode makes code read differently to a reviewer than to the compiler | B2, B5 | 2 | 2 | C-06, C-43 |
| 16 | AC-16 | Memory notes or generated summaries are poisoned and reused across sessions | B2 | 2 | 2 | C-24 |
| 17 | AC-17 | An agent is talked into acting outside the repository, for example commenting on issues or calling services | B3 | 2 | 2 | C-20, C-25 |
| 18 | AC-18 | A merged agent change is harmful and cannot be traced or reverted | B5 | 1 | 3 | C-37, C-44, C-45 |
| 19 | AC-19 | Index poisoning makes crafted files rank first for common queries | B2 | 2 | 1 | C-01, C-34 |
| 20 | AC-20 | Pathological queries or inputs exhaust shared resources | B1, B6 | 2 | 1 | C-08, C-35, C-55 |
| 21 | AC-21 | Another account on a shared machine reads indexed code through the daemon's socket | B8 | 1 | 2 | C-54 |
| 22 | AC-22 | A tampered, replayed or wrong-platform binary is installed through the update channel | B8 | 1 | 3 | C-53 |

## 6. Exfiltration channels

Every channel through which data could leave has a control (SEC-008).

| Channel | Example | Control | Owning phase |
|---|---|---|---|
| Network egress from a sandbox | Test posts data to an attacker's server | C-12 default-deny egress through a proxy with an allowlist | BP-36, BP-37 |
| DNS | Data encoded in DNS lookups | C-12 DNS resolved only by the proxy | BP-36 |
| Package-manager requests | Data in package names or query strings to a registry | C-12 registry allowlist; C-14 pull-through mirror; request size caps | BP-36, BP-37 |
| Pull-request and commit content | Secrets pasted into a diff, description or commit message | C-40 secret gate on diff, messages and description; C-22 sanitised text | BP-39, BP-45 |
| Generated links and images | A link or image URL carrying data to an attacker's host | C-22 no remote images; links to allow-listed hosts only | BP-45 |
| Logs and traces | Content written to logs readable by more people | C-52 redaction lint on every `tracing` call; C-05 redaction in traces | BP-05, BP-07 |
| Prompts to model providers | Code sent to an unapproved provider | C-50 model gateway policy; C-51 provider register | BP-29 |
| Tool results to a client | Secrets returned by search | C-05 secret redaction in every content path | BP-07 |
| Embeddings | Vectors exported and inverted | C-33 raw vectors never returned | BP-30 |
| Cross-tenant query results | Shared index leaks across tenants | C-30, C-32 | BP-24 |

## 7. Mapping to the OWASP Top 10 for Agentic Applications

Category names follow the December 2025 publication.

| Category | Controls | Owning phases |
|---|---|---|
| ASI01 Agent goal hijack | C-01, C-02, C-03, C-04, C-20, C-21 | BP-03, BP-11, BP-34, BP-45 |
| ASI02 Tool misuse and exploitation | C-20, C-21, C-25 | BP-11, BP-45 |
| ASI03 Identity and privilege abuse | C-13, C-30, C-31, C-46 | BP-24, BP-37 |
| ASI04 Agentic supply chain vulnerabilities | C-14, C-23, C-41, C-47 | BP-01, BP-24, BP-36, BP-39 |
| ASI05 Unexpected code execution | C-07, C-10, C-11 | BP-06, BP-36, BP-37 |
| ASI06 Memory and context poisoning | C-01, C-24, C-34 | BP-03, BP-34 |
| ASI07 Insecure inter-agent communication | C-26 | BP-43 |
| ASI08 Cascading failures | C-35, C-48, C-55 | BP-26, BP-45 |
| ASI09 Human-agent trust exploitation | C-42, C-43, C-44 | BP-40, BP-45 |
| ASI10 Rogue agents | C-20, C-45, C-48 | BP-40, BP-45 |

## 8. Trust model in code

`cerag-core::trust` defines the trust classes and labelled values (BP-03).

| Class | Code | Content | May grant instruction authority |
|---|---|---|---|
| System | `S` | CERAG's own metadata: paths, symbol kinds, line numbers, scores, status | No (it is not content) |
| Reviewed repository | `R1` | Files on protected branches that passed review rules | No |
| Unreviewed repository | `R2` | Pull-request branches, forks, working trees | No |
| External contributor text | `X` | Issues, comments, reviews and commit messages from outside the organisation; CI logs | No |
| Third-party code | `D` | Dependencies, vendored code, third-party generated code | No |

**Rules.**

- Combining content yields the **least trusted** class of its inputs, and the union of its provenance.
- Reading any non-system content marks a session as processing untrusted input.
- A model's output derived from labelled content carries the least trusted label of that content (information-flow labels, BP-45).

## 9. Preventive and detective controls

| Kind | Counts as | Examples |
|---|---|---|
| Preventive | Deterministic code outside the model, or an isolation boundary | Sandbox, egress proxy, policy engine, schema validation, permission filters, secret redaction |
| Detective | Anything that judges content or behaviour statistically | Injection classifier, intent judge, review model, anomaly alerts |

A requirement that calls for prevention is met only by a preventive control. `controls.yaml` records the kind of every control, and the registry test rejects a preventive control whose mechanism is a model.

## 10. Keeping this current

- Each phase exit runs [`phase-exit-checklist.md`](phase-exit-checklist.md).
- A control moves from `planned` to `implemented` when its owning phase exits, and must then name a test that proves it. CI enforces this (`crates/cerag-core/tests/control_registry.rs`).
- Red-team scenarios (EVAL-040 to EVAL-057) are added by the phase that introduces the boundary they test, and certified in BP-49.
- The [BP-49 coverage audit](red-team.md) distinguishes individual boundary tests from certification evidence. The [unsigned BP-49 report](../eval/bp49/README.md) records plaintext canary prevention and the remaining encrypted install egress risk.
