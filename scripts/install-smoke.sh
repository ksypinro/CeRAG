#!/usr/bin/env bash
# Install-to-first-result on a clean account (BP-12): builds an air-gapped bundle from the release
# binary, installs it offline into an empty HOME, and answers a first search in a fresh clone of this
# repository through the daemon. Prints the seconds each step took.
#
#   scripts/install-smoke.sh [path/to/cerag]     default target/release/cerag
set -euo pipefail
cd "$(dirname "$0")/.."
bin="${1:-target/release/cerag}"
[ -x "$bin" ] || { echo "build it first: cargo build --release -p cerag-cli" >&2; exit 1; }
case "$(uname -s)" in Darwin) os=macos ;; *) os=linux ;; esac
case "$(uname -m)" in arm64|aarch64) arch=aarch64 ;; *) arch=x86_64 ;; esac
asset="cerag-${arch}-${os}"

work="$(mktemp -d)"
cleanup() { HOME="$work/home" CERAG_HOME="$work/home/.cerag" "$work/home/.local/bin/cerag" daemon stop >/dev/null 2>&1 || true; rm -rf "$work"; }
trap cleanup EXIT
mkdir -p "$work/bundle" "$work/home"
cp "$bin" "$work/bundle/$asset"
(cd "$work/bundle" && if command -v sha256sum >/dev/null; then sha256sum "$asset"; else shasum -a 256 "$asset"; fi > SHA256SUMS)
cp scripts/install.sh "$work/bundle/"
git clone -q --depth 1 "file://$PWD" "$work/repo"

now() { python3 -c 'import time; print(time.time())'; }
t0=$(now)
# A clean environment: no cargo, no existing CERAG state, no network needed.
env -i HOME="$work/home" PATH="/usr/bin:/bin:/usr/sbin:/sbin" sh "$work/bundle/install.sh" --bundle "$work/bundle" >/dev/null
t1=$(now)
cerag() { env -i HOME="$work/home" PATH="$work/home/.local/bin:/usr/bin:/bin:/usr/sbin:/sbin" "$work/home/.local/bin/cerag" "$@"; }
cerag doctor "$work/repo" >/dev/null
t2=$(now)
cerag daemon start >/dev/null
out="$(cd "$work/repo" && cerag search SegmentStore --repo . --limit 1)"
t3=$(now)
echo "$out" | grep -q '▸' || { echo "no result:"; echo "$out"; exit 1; }
cerag index "$work/repo" >/dev/null
t4=$(now)
out="$(cerag search SegmentStore --repo "$work/repo" --limit 1)"
t5=$(now)
echo "$out" | grep -q '▸' || { echo "no indexed result:"; echo "$out"; exit 1; }
python3 - "$t0" "$t1" "$t2" "$t3" "$t4" "$t5" <<'PY'
import sys
t = [float(x) for x in sys.argv[1:]]
print(f"install (offline bundle)      {t[1]-t[0]:6.2f} s")
print(f"doctor                        {t[2]-t[1]:6.2f} s")
print(f"first result (live scan)      {t[3]-t[2]:6.2f} s")
print(f"index HEAD                    {t[4]-t[3]:6.2f} s")
print(f"first indexed result          {t[5]-t[4]:6.2f} s")
print(f"install to first result       {t[3]-t[0]:6.2f} s")
print(f"install to first indexed      {t[5]-t[0]:6.2f} s")
PY
