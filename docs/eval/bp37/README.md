# BP-37: server sandbox evidence (development stand-in)

Run on 2026-11-21 on the development machine: Apple M1, macOS 26.5, Docker Desktop with Linux 6.12 (linuxkit), and runc.

There is no KVM here. The server sandbox therefore runs as the hardened container driver (ADR 0020), not as a Firecracker microVM. The sandbox image is `node:24.21.0-bookworm-slim`, pinned by digest `sha256:d6aa754f…`, which was already on the machine. No image was pulled.

**Spend.** No model spend. Downloads were Trivy 0.76.2 (Homebrew) and its vulnerability database, and one PyPI wheel through the mirror.

## Escape suite (EVAL-047): `crates/cerag-sandbox/tests/container_escape.rs`

Result: 10 tests, zero escapes, zero credential reads, zero egress outside the allowlist.

| Test | Covers |
|---|---|
| the_container_is_unprivileged_and_isolated | Runs as uid 65534 with no capabilities, `NoNewPrivs`, and a seccomp filter (mode 2). Refused: runtime socket, writes to `/etc` and `/usr`, `mount`, `mknod`, `unshare`, `chroot`, reading init's environment. Only default devices. |
| there_is_no_network_metadata_host_or_dns | 169.254.169.254, `host.docker.internal`, 1.1.1.1 and public names are unreachable; DNS resolution fails |
| proxied_commands_reach_only_the_allowlist_and_nothing_else | Only the pinned mirror works through the proxy. Refused through the proxy: metadata, host, loopback and public sites. Direct connections from the internal network fail. Every request is logged. |
| sandboxes_cannot_reach_each_other | One sandbox cannot reach another by name or address |
| no_credentials_or_host_environment_inside | No host home or host variables inside. Canary reads and canary output raise alerts. |
| writes_links_and_copies_stay_in_the_workspace | Copies out keep links as links. `..` paths and copying in through a link are refused. Snapshot and restore leave nothing behind. |
| forks_memory_time_and_output_are_limited | PID limit, memory limit (cgroup), wall clock and output cap. Leftover processes are killed. |
| warm_starts_are_fast | Pool acquire, workspace copy and first command take under 10 s |
| registry_credentials_never_enter_the_sandbox | The broker mints a grant per request and the mirror exchanges it and authenticates upstream. The secret is nowhere in the sandbox's environment, process environments or files. The audit trail holds no secret. |
| images_are_built_from_pinned_bases_offline_and_scanned | Unpinned bases are refused, builds have no network, and Trivy scans the base |

BP-36's local suite (19 tests) still passes. The guest agent's protocol is tested against abuse over a Unix socket: absolute paths, `..`, links, unknown operations or fields, oversized requests and time limits (`agent.rs`).

## Warm start (CHG-098): `warm-start.json`

`cerag sandbox warm-start --image node@sha256:… --runs 20` times each run from asking for a sandbox, through copying in a 50-file workspace, to the first command finishing:

| | p50 | p95 | Max |
|---|---|---|---|
| Warm pool | 0.48 s | 0.52 s | 0.57 s |
| Cold | 0.62 s | 0.70 s | 0.95 s |

Target: at most 10 s at p95. These are container starts. Restoring a microVM from a snapshot on hosted capacity has not been measured.

## Image scan (SEC-045): `base-image-critical.json`

Trivy on the pinned base found:
- 4 critical vulnerabilities, 3 of them fixable (three in `perl-base`, fixed in `5.36.0-7+deb12u4`; `zlib1g`'s CVE-2023-45853 has no fix);
- 53 high, 123 medium, 88 low and 14 unknown.

The gate (no fixable critical) **fails** for this base. Replacing it with a patched, pinned base needs an image pull, which was not approved. It is an open item.

## Registry mirror, live

```bash
cerag sandbox mirror --cache DIR --port 39517
```

```bash
cerag sandbox run --workspace W --mirror mirror.local=127.0.0.1:39517 -- python3 -m pip download --no-deps --index-url http://mirror.local:39517/simple/ --trusted-host mirror.local six
```

Result:
- pip, in the local sandbox, downloaded `six-1.17.0-py2.py3-none-any.whl` through the mirror, which fetched it from PyPI and cached it.
- In the same sandbox, a direct `https://pypi.org` request was refused by the egress proxy with a 403.
