# 0019. Local sandbox: our own Rust drivers on Seatbelt and bubblewrap, following Anthropic's sandbox runtime

- **Status:** Accepted for development. The macOS driver is verified by the escape suite; the Linux driver is not run yet
- **Date:** 2026-11-20
- **Decision:** implementation plan BP-36 (local sandbox and egress proxy), task 36.1's build-or-reuse question
- **Owners:** Security
- **Review date:** BP-37 (server sandbox), BP-49 (red team), and on each major macOS release

## Context

BP-36 runs repository-controlled code on a developer's machine: tests, build scripts, language servers, build-target queries and code-mode scripts. The requirements are:
- no credentials (CHG-034);
- writes only to the workspace and a private temporary directory, and no reads of credential locations (CHG-031);
- network only through a filtering proxy outside the sandbox (CHG-033);
- resource limits (CHG-035, SEC-053);
- Git hardening (CHG-036);
- package-manager hardening and two-phase installation (CHG-037, SEC-085);
- canaries (SEC-036);
- capped, redacted, labelled output (CHG-039).

The plan asks us to evaluate Anthropic's open-source sandbox runtime (`@anthropic-ai/sandbox-runtime`, `srt`) as a base before writing our own.

## What the sandbox runtime offers

From its published README and source (read, not installed; Apache-2.0, labelled beta):

- **macOS:** a generated Seatbelt profile run with `sandbox-exec`. Writes are limited to allowed paths, reads of listed paths are denied, and the network is limited to a localhost proxy port.
- **Linux:** bubblewrap with the network namespace removed. Two proxies (HTTP and SOCKS5) are reached over Unix sockets bridged into the namespace with `socat`, and a seccomp filter blocks other Unix sockets.
- **Proxies:** a domain allowlist and denylist, with a check on resolved addresses.
- **Packaging:** a TypeScript library and CLI for Node.js.

It does not provide:
- resource limits;
- canaries;
- Git hardening;
- package-manager configuration;
- two-phase installation;
- output capture with redaction and labels;
- an interface like `SandboxDriver` that BP-37's server sandbox can also implement.

## Options

| | Adopt `srt` | Our own drivers, same mechanisms |
|---|---|---|
| Runtime | Node.js on every developer machine, beside a single Rust binary | None beyond the OS (`sandbox-exec`, `bwrap`) |
| Missing pieces | All of the second list above, written around it in Rust anyway | Written once, in one place |
| Interface | A CLI wrapping a command; the proxy, limits and capture live elsewhere | `SandboxDriver` and `Sandbox` from the plan, shared with BP-37 |
| Maintenance | Tracks a beta project's releases; the supply chain grows by an npm tree | We follow OS changes ourselves (the plan's ongoing cost) |
| Proven mechanisms | Yes | The same ones, re-verified here by the escape suite |

## Decision

Write our own drivers in `cerag-sandbox`, using the runtime's mechanisms:
- **macOS:** a generated Seatbelt profile;
- **Linux:** bubblewrap with no network namespace access;
- **Network:** a loopback HTTP and SOCKS5 proxy with a domain allowlist, as the only network.

We add what the runtime lacks:
- **Launcher.** It sets resource limits, then executes the command.
- **Parent watch.** It enforces wall-clock time, memory and output volume, and kills leftover processes.
- **Proxy.** It refuses IP literals and private, link-local and metadata addresses after its own DNS resolution, logs every request, caps uploads and looks for the canary.
- **Empty environment** baseline.
- **Git hardening.**
- **Package-manager configuration** and two-phase installation.
- **Canary files**, detected by access time.
- **Output capture** with the secret scanner and trust label `X`.

Probes made on this machine (macOS 26.5) before writing the profile showed four things:
- **Allow-after-deny.** The last matching rule wins. So the profile can deny the whole home directory and then allow the workspace again.
- **Services.** With `(allow default)`, sandboxed code could read the clipboard and start applications through Launch Services (`open -a`), which run outside the sandbox. The profile now denies those services, Apple events and the keychain daemons.
- **Blocked already.** `launchctl submit`, and reading other processes' environments with `ps eww`, were blocked under `(allow default)` already. They stay in the escape suite.
- **Socket paths.** A Unix socket path is limited to 104 bytes. The code-mode socket must have a short path.

## Consequences

- **Verified on macOS.** On macOS the escape suite runs for real (`crates/cerag-sandbox/tests/escape.rs`, 17 tests at BP-36, 19 since BP-35 added CONNECT, rollback and loopback checks) and passes. It covers:
  - credential reads, the real home directory and another repository;
  - the environment;
  - the metadata endpoint;
  - symbolic- and hard-link tricks;
  - DNS exfiltration;
  - writes outside the workspace;
  - forking past limits;
  - direct network and local services;
  - the egress allowlist and upload cap;
  - canaries;
  - Git hardening;
  - launching programs outside the sandbox;
  - two-phase installation.
- **Linux is not verified.** The development machine is macOS, and no Linux environment was set up (decided 2026-11-20). The Linux driver's arguments are generated and unit-tested. Running it, a seccomp filter, cgroup limits and the Unix-socket bridge to the proxy are not built. Proxied commands are refused on Linux.
- **macOS weaknesses** (the plan's stated trade-off):
  - **Memory.** macOS does not enforce address-space limits. Memory is the parent's watch of resident memory every 250 ms, so a fast spike can pass it.
  - **Processes.** `RLIMIT_NPROC` counts the user's processes, so the allowance is added to the user's current count.
  - **Disk.** Disk is limited per file (`RLIMIT_FSIZE`), not in total.
  - **Escaped processes.** A process that leaves the command's process group is found by a marker in its environment. A process that re-executes with a cleared environment escapes this sweep, though it stays inside the sandbox.
- **Profile.** The profile starts from `(allow default)`, so new macOS services are allowed until denied. Moving to `(deny default)` with an allowlist is stronger. It is planned with the red team (BP-49), because an allowlist of services must be maintained per macOS release.
- **Reads outside the home directory are allowed** (system files, other users' world-readable files). Credential locations outside the home directory that are denied: `/Library/Keychains`, and `/private/var/db/dslocal`.
- **Registry credentials.** Credentials for private registries are not added by the proxy. HTTPS `CONNECT` is a tunnel, so the proxy can only add credentials to plain-HTTP mirrors. BP-37's pull-through mirror (control C-14) holds registry credentials on servers.
