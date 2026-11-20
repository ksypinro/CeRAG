# The local sandbox (BP-36)

CERAG runs repository-controlled code (build scripts, tests, code-mode scripts) in a sandbox on your machine. Inside it:
- there are no credentials;
- nothing outside the workspace can be written;
- the network is reachable only through an allowlist.

The design and its limits are in ADR 0019; the crate is `cerag-sandbox`.

## Commands

```bash
cerag sandbox check
```

A quick self-check. It runs a command, then confirms three things:
- the home directory is unreadable;
- there is no network;
- writes outside the workspace fail.

```bash
cerag sandbox run --workspace ../repo-worktree --allow registry.npmjs.org --timeout 300 -- npm ci --ignore-scripts
```

Runs one command and prints the result as JSON: exit code, capped and redacted output labelled `X`, canary alerts and denied requests. Without `--allow`, the command has no network at all.

The workspace should be a worktree (`cerag worktree`) or a scratch clone. For a clone, the sandbox rewrites `.git/config` to safe keys, so it asks for `--sanitise-git`.

```bash
cerag codemode run --socket /tmp/cerag.sock --sdk sdk script.py
```

Runs a code-mode script (SEC-086). The only things it can reach are the read tools served by `cerag codemode serve` on that socket. Keep the socket path short: macOS limits it to 104 bytes.

## What the sandbox does

| Area | macOS (verified) | Linux (generated, not run yet) |
|---|---|---|
| Isolation | Seatbelt profile per command (`sandbox-exec`) | bubblewrap, every namespace unshared |
| Writes | Workspace, the sandbox's home and temporary directory | The same, by bind mounts |
| Reads | Your whole home directory denied, except the workspace and listed toolchains; credential files denied everywhere | Home replaced by an empty file system |
| Network | Only the egress proxy's loopback port, for proxied commands. With `loopback`, serving and connecting on localhost too, which on macOS is shared with your machine | None; proxied commands are refused until the socket bridge exists |
| Services | Clipboard, Launch Services, Apple events and keychain daemons denied | — |
| Limits | CPU, open files, file size and processes (launcher); wall clock, memory and output: kept head and tail, and a kill limit (64 MiB by default) (parent) | The same, plus address space |

**Egress proxy.** It is outside the sandbox and speaks HTTP `CONNECT`, plain HTTP and SOCKS5. It:
- allows listed domains only, on ports 80 and 443, and pinned mirrors;
- resolves names itself and refuses IP literals and private, link-local and metadata addresses;
- logs every request to `meta/egress.jsonl` in the sandbox directory;
- cuts connections that upload more than the cap (1 MiB by default).

**Environment.** Every command starts from an empty environment with its own `HOME`. It has:
- no SSH agent;
- Git with hooks, fsmonitor and credential helpers off;
- package managers with install scripts off and a 7-day minimum release age.

Variables that would carry credentials cannot be passed in.

**Two-phase installation** (`cerag_sandbox::packages`). The fetch phase runs with the network open to the ecosystem's registries and scripts off. The build phase then runs with the network closed, whatever its commands ask for.

**Canaries.** Fake credentials sit in the sandbox's home (`.aws/credentials`, `.ssh/id_ed25519`, `.config/gh/hosts.yml` and others). Reading or changing one raises an alert, and so does the token turning up in output or in a request.

## Testing

```bash
cargo test -p cerag-sandbox
```

On macOS this includes the escape suite, 19 tests that try to get out for real (plus a live proxy check, ignored by default because it needs the network). Local CI (`make ci`) runs it before every push.
