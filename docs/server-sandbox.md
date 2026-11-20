# The server sandbox (BP-37)

On servers, CERAG runs untrusted repository code in a sandbox per run, destroyed afterwards. Credentials stay outside it. ADR 0020 records the choice of technology. On the development machine the sandbox is a hardened container; the hosted tier is a Firecracker microVM.

## Pieces

| Piece | Where | What it does |
|---|---|---|
| Container driver | `cerag_sandbox::container` | A per-run container, unprivileged, with every capability dropped, `no-new-privileges`, a seccomp filter, a read-only root, tmpfs workspace and home, and limits. Files go in and out as tar streams. |
| Warm pool | `container::WarmPool` | Pre-started containers. Acquiring one copies the workspace in (CHG-098). |
| Network | `container` and `egress` | No network at all, or an internal network per sandbox with a relay to the host's egress proxy as the only way out |
| Registry mirror | `cerag_sandbox::mirror` | A pull-through mirror for Python's simple API. It authenticates upstream with credentials from the broker, rewrites links to itself, and caches files (SEC-032). |
| Credential broker | `cerag_authz::broker` | Holds upstream credentials (from a `0600` file). It mints short-lived grants per operation, scoped to one repository and the fewest permissions, and audits every mint without secrets (SEC-030, SEC-031). |
| Images | `cerag_sandbox::image` | Pinned bases only, builds with no network or pulls, a Trivy scan, and a gate on fixable critical vulnerabilities (SEC-045) |
| microVM | `cerag_sandbox::firecracker` | Firecracker configuration, jailer arguments, and a network namespace whose only route is the proxy. Generated, not run here. |
| Guest agent | `cerag_sandbox::agent` | The JSON-lines protocol the agent inside a VM answers over vsock: exec, write and read inside the workspace, with abuse refused |

## Commands

```bash
cerag sandbox warm-start --image IMAGE@sha256:... [--runs N]
```

```bash
cerag sandbox mirror --cache DIR [--port N] [--secrets FILE --upstream NAME --index URL --files URL]
```

```bash
cerag sandbox run --workspace DIR --mirror NAME=127.0.0.1:PORT -- COMMAND
```

```bash
cerag sandbox image build --context DIR --file CONTAINERFILE --tag TAG
```

```bash
cerag sandbox image scan IMAGE [--offline]
```

## Image requirements

The container driver needs these in the image:
- `sh`, `tar` (GNU), `timeout`, `sleep`, `stat`, `touch` and `find`;
- for proxied commands, a relay image with `node`.

Both images must be pinned by digest.

## Evidence

`docs/eval/bp37/`.
