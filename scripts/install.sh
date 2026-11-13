#!/bin/sh
# Installs the cerag binary (BP-12, NFR-060, NFR-073).
#
#   scripts/install.sh                         latest release, downloaded with curl
#   scripts/install.sh --version v0.2.0        a given release
#   scripts/install.sh --bundle DIR            an unpacked air-gapped bundle: no network at all
#   scripts/install.sh --prefix DIR            install directory (default ~/.local/bin)
#
# Checks before installing: the SHA-256 checksum always; the minisign signature when a release key is
# pinned below and `minisign` is installed; otherwise the Sigstore bundle when `cosign` is installed.
set -eu

REPO="ksypinro/CeRAG"
# The release's minisign public key, pinned when it is created (see docs/install.md).
MINISIGN_PUBKEY=""

prefix="${HOME}/.local/bin"
bundle=""
version="latest"
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) prefix="$2"; shift 2 ;;
    --bundle) bundle="$2"; shift 2 ;;
    --version) version="$2"; shift 2 ;;
    -h|--help) sed -n '2,9p' "$0"; exit 0 ;;
    *) echo "install.sh: unknown option $1" >&2; exit 2 ;;
  esac
done

case "$(uname -s)" in
  Darwin) os=macos ;;
  Linux) os=linux ;;
  *) echo "install.sh: unsupported system $(uname -s); use macOS, Linux or WSL 2" >&2; exit 1 ;;
esac
case "$(uname -m)" in
  arm64|aarch64) arch=aarch64 ;;
  x86_64|amd64) arch=x86_64 ;;
  *) echo "install.sh: unsupported architecture $(uname -m)" >&2; exit 1 ;;
esac
asset="cerag-${arch}-${os}"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

if [ -n "$bundle" ]; then
  for f in "$asset" SHA256SUMS; do
    [ -f "$bundle/$f" ] || { echo "install.sh: $bundle/$f is missing" >&2; exit 1; }
    cp "$bundle/$f" "$work/"
  done
  for f in "$asset.minisig" "$asset.sigstore.json"; do
    [ -f "$bundle/$f" ] && cp "$bundle/$f" "$work/"
  done
else
  if [ "$version" = latest ]; then
    base="https://github.com/$REPO/releases/latest/download"
  else
    base="https://github.com/$REPO/releases/download/$version"
  fi
  for f in "$asset" SHA256SUMS; do
    curl -fsSL --proto '=https' -o "$work/$f" "$base/$f"
  done
  for f in "$asset.minisig" "$asset.sigstore.json"; do
    curl -fsSL --proto '=https' -o "$work/$f" "$base/$f" 2>/dev/null || rm -f "$work/$f"
  done
fi

cd "$work"
line="$(grep " $asset\$" SHA256SUMS || true)"
[ -n "$line" ] || { echo "install.sh: SHA256SUMS has no entry for $asset" >&2; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then
  echo "$line" | sha256sum -c - >/dev/null
else
  echo "$line" | shasum -a 256 -c - >/dev/null
fi
echo "checksum    ok"

if [ -n "$MINISIGN_PUBKEY" ] && [ -f "$asset.minisig" ] && command -v minisign >/dev/null 2>&1; then
  minisign -Vqm "$asset" -P "$MINISIGN_PUBKEY"
  echo "signature   ok (minisign)"
elif [ -f "$asset.sigstore.json" ] && command -v cosign >/dev/null 2>&1; then
  cosign verify-blob --bundle "$asset.sigstore.json" \
    --certificate-identity-regexp "^https://github.com/$REPO/" \
    --certificate-oidc-issuer https://token.actions.githubusercontent.com "$asset" >/dev/null 2>&1
  echo "signature   ok (Sigstore)"
else
  echo "signature   not checked: install minisign or cosign to verify it (checksum only)" >&2
fi

mkdir -p "$prefix"
chmod 0755 "$asset"
mv "$asset" "$prefix/cerag.tmp.$$"
mv "$prefix/cerag.tmp.$$" "$prefix/cerag"
echo "installed   $("$prefix/cerag" --version) at $prefix/cerag"
case ":$PATH:" in
  *":$prefix:"*) ;;
  *) echo "note        $prefix is not on your PATH" ;;
esac
echo
echo "Next: run \`cerag doctor\` in a repository, then add the MCP server to your agent, for example:"
echo "  claude mcp add cerag -- $prefix/cerag mcp --repo /path/to/repo"
