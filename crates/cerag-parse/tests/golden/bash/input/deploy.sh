#!/usr/bin/env bash
set -euo pipefail
source ./lib/common.sh

TARGET="${1:-staging}"

# Builds the image.
build() {
  docker build -t "app:$TARGET" .
}

deploy() {
  build
  kubectl apply -f "k8s/$TARGET"
}

deploy
