#!/usr/bin/env bash
# Builds the cerag binary twice in separate target directories and fails if the binaries differ.
set -euo pipefail
cd "$(dirname "$0")/.."
export RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"
export CARGO_INCREMENTAL=0
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
for n in 1 2; do
  CARGO_TARGET_DIR="$work/t$n" cargo build --release --locked -q -p cerag-cli
done
sum() { shasum -a 256 "$1" | cut -d' ' -f1; }
a="$(sum "$work/t1/release/cerag")"
b="$(sum "$work/t2/release/cerag")"
echo "build 1: $a"
echo "build 2: $b"
if [ "$a" != "$b" ]; then
  echo "cerag is not reproducible: the two builds differ" >&2
  exit 1
fi
echo "reproducible"
