# Installing CERAG locally (BP-12)

CERAG is one binary, `cerag`, for macOS and Linux on arm64 and x64, and for Windows through WSL 2
(NFR-071). It needs `git` 2.31 or later and no configuration for common repository layouts (NFR-060).

## Install

**From a release.** The script picks your platform, checks the SHA-256 checksum, checks the signature
when `minisign` or `cosign` is installed, and installs to `~/.local/bin`:

```bash
curl -fsSL https://github.com/ksypinro/CeRAG/raw/main/scripts/install.sh | sh
```

While the repository is private, download the release with `gh release download` and use the bundle
route below.

**Air-gapped** (NFR-073). Each release has `cerag-<version>-bundle.tar.gz`: the binaries for every
platform, `SHA256SUMS`, the signatures, `install.sh` and this page. Grammars and query packs are
compiled into the binary. Copy the bundle across, then:

```bash
tar -xzf cerag-0.1.0-bundle.tar.gz
sh cerag-0.1.0-bundle/install.sh --bundle cerag-0.1.0-bundle
```

**Manually.** Download `cerag-<arch>-<os>` (for example `cerag-aarch64-macos`), check it against
`SHA256SUMS`, make it executable and put it on your `PATH`.

## Check the installation

```bash
cerag doctor /path/to/repo
```

`doctor` checks versions and protocol revisions, the platform, permissions on `~/.cerag`, free disk
space, `git`, the open-file limit, file-watcher limits (inotify on Linux), the daemon and its memory, the
index's integrity, whether the repository is indexed, network settings and the update key. Each problem
comes with a fix; the exit code is 1 when a check fails.

## Connect an agent

Add CERAG as an MCP server that runs `cerag mcp --repo /path/to/repo`. For Claude Code:

```bash
claude mcp add cerag -- cerag mcp --repo /path/to/repo
```

Other clients take the same command in their MCP configuration (`"command": "cerag", "args": ["mcp",
"--repo", "/path/to/repo"]`). Add `--profile full` for `index_status`.

The first `cerag mcp` starts the per-user daemon; later ones, from any agent, share it. The daemon
indexes the repository in the background and keeps the working tree searchable. Until the first index is
ready, answers come from a live scan of the working tree, and say so.

## Keep the daemon running (optional)

Without a service, the daemon starts on demand and runs until `cerag daemon stop` or a reboot. To start
it at login:

```bash
cerag daemon service > ~/Library/LaunchAgents/dev.cerag.daemon.plist   # macOS
cerag daemon service > ~/.config/systemd/user/cerag.service             # Linux
```

The printed file says how to load it.

## Update

`cerag update cerag-<arch>-<os>` installs a release binary when its `.minisig` signature verifies
against the key pinned in the running binary, names this platform, and is newer than the installed
version (SEC-044). It keeps the previous binary as `cerag.old` and stops the running daemon, so the next
`cerag mcp` starts the new one. The same command works from an air-gapped bundle.

Until the release signing key exists (an open decision), builds pin no key and `cerag update` refuses;
install new versions with the steps above.

## Offline operation

Nothing in local mode opens a network connection (NFR-035). The only outbound traffic is trace export
when `OTEL_EXPORTER_OTLP_ENDPOINT` is set, which `cerag doctor` reports. Features that call an external
model arrive later and are opt-in.

## Uninstall

```bash
cerag daemon stop
rm ~/.local/bin/cerag
rm -rf ~/.cerag
```
