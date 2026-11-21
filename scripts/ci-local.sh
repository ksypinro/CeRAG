#!/usr/bin/env bash
# Local CI: the jobs of .github/workflows/ci.yml and fuzz.yml, run on this machine instead of GitHub
# Actions (disabled for this repository on 2026-11-19; the project pays for no hosted CI).
#
#   scripts/ci-local.sh                 every job
#   scripts/ci-local.sh rust python     only these jobs
#   make ci                             the same as the first form
#
# Jobs (the GitHub job each mirrors):
#   rust            fmt --check, clippy -D warnings, cargo test --workspace      (rust)
#   python          the eval package's unit tests                                (python)
#   supply-chain    cargo deny: advisories, bans, licences, sources              (supply-chain)
#   postgres        catalogue conformance over TLS, then the PITR drill          (server-storage)
#   nats            the event bus on NATS JetStream                              (server-storage)
#   eval-containers the T6 container path                                        (eval-containers)
#   reproducible    two clean release builds, compared                           (reproducible)
#   install-smoke   offline install into an empty home, then a first search      (install-smoke)
#   fuzz            each cargo-fuzz target for 60 seconds                        (fuzz.yml)
#   self-verify     cerag verify --static on this branch's diff from main; a non-blocking
#                   shadow check until the false-block rate is measured (SEC-046, REL-004)
#
# A job whose tools or images are not on this machine is SKIPPED, with the command that enables it;
# nothing is downloaded. Logs go to target/ci-local/<commit>/. When every job that ran passed on a
# clean tree, the commit is marked passed in .git/ci-local/, which the pre-push hook checks
# (scripts/install-hooks.sh).
set -uo pipefail
cd "$(dirname "$0")/.."
export PATH="/opt/homebrew/opt/rustup/bin:$PATH"
export CARGO_INCREMENTAL=0 CARGO_TERM_COLOR=never

all=(rust python supply-chain postgres nats eval-containers reproducible install-smoke fuzz self-verify)
jobs=("$@")
[ ${#jobs[@]} -eq 0 ] && jobs=("${all[@]}")

sha=$(git rev-parse HEAD)
dirty=$(git status --porcelain --untracked-files=no | head -1)
logs="target/ci-local/${sha:0:12}"
mkdir -p "$logs"
compose="docker compose -p compose -f deploy/compose/compose.yaml"
ca="$PWD/deploy/compose/certs/ca.pem"
pg="host=localhost port=5432 user=cerag password=cerag dbname=cerag sslmode=require sslrootcert=$ca"

have_image() { docker image inspect "$1" >/dev/null 2>&1; }
docker_ok() { docker info >/dev/null 2>&1; }

# Each job prints why it skipped on stdout's last line and returns 77 to skip.
job_rust() {
  cargo fmt --all --check &&
    cargo clippy --workspace --all-targets --all-features --locked -- -D warnings &&
    cargo test --workspace --locked &&
    PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests -p "test_b1.py" -v
}
job_python() { PYTHONPATH=eval/src python3 -m unittest discover -s eval/tests -v; }
job_supply_chain() {
  command -v cargo-deny >/dev/null || { echo "skip: cargo-deny is not installed (cargo install --locked cargo-deny)"; return 77; }
  cargo deny check advisories bans licenses sources
}
job_postgres() {
  docker_ok || { echo "skip: Docker is not running"; return 77; }
  have_image postgres:17-alpine || { echo "skip: needs the postgres:17-alpine image (docker pull postgres:17-alpine)"; return 77; }
  [ -f "$ca" ] || deploy/compose/dev-certs.sh || return 1
  $compose up -d --wait --pull never postgres || return 1
  CERAG_TEST_POSTGRES="$pg" CERAG_TEST_CA="$ca" cargo test -p cerag-server --locked --test pg_conformance -- --nocapture &&
    deploy/compose/pitr-drill.sh compose
}
job_nats() {
  docker_ok || { echo "skip: Docker is not running"; return 77; }
  have_image nats:2.11-alpine || { echo "skip: needs the nats:2.11-alpine image (docker pull nats:2.11-alpine)"; return 77; }
  $compose up -d --wait --pull never nats || return 1
  CERAG_TEST_NATS=localhost:4222 cargo test -p cerag-server --locked --test bus -- --nocapture
}
job_eval_containers() {
  docker_ok || { echo "skip: Docker is not running"; return 77; }
  have_image python:3.12-slim || { echo "skip: needs the python:3.12-slim image and network for pip (docker pull python:3.12-slim)"; return 77; }
  PYTHONPATH=eval/src CERAG_EVAL_DOCKER=1 python3 -m unittest discover -s eval/tests -p "test_env_docker.py" -v
}
job_reproducible() { scripts/check-reproducible.sh; }
job_install_smoke() { cargo build --release --locked -p cerag-cli && scripts/install-smoke.sh; }
job_fuzz() {
  rustup toolchain list | grep -q '^nightly' || { echo "skip: needs the nightly toolchain and cargo-fuzz (rustup toolchain install nightly --profile minimal; cargo +nightly install --locked cargo-fuzz)"; return 77; }
  command -v cargo-fuzz >/dev/null || { echo "skip: needs cargo-fuzz (cargo +nightly install --locked cargo-fuzz)"; return 77; }
  (cd fuzz && for t in $(cargo +nightly fuzz list); do cargo +nightly fuzz run "$t" -- -max_total_time=60 || exit 1; done)
}

# SEC-046: CERAG's own changes go through CERAG's verifier. Shadow mode: the verdict is reported in
# the log and never fails the job; only an error running the verifier does.
job_self_verify() {
  base=$(git merge-base HEAD origin/main 2>/dev/null || git merge-base HEAD main 2>/dev/null) || { echo "skip: no main branch to compare with"; return 77; }
  [ "$base" = "$(git rev-parse HEAD)" ] && { echo "skip: HEAD is main; nothing to verify"; return 77; }
  cargo build -q -p cerag-cli || return 1
  git diff --binary --full-index "$base" HEAD >"$logs/self-verify.patch"
  target/debug/cerag verify --static --repo . --base "$base" --patch "$logs/self-verify.patch" \
    --out "$logs/self-verify" --task "$(git log -1 --format=%s)"
  code=$?
  case $code in
    0|1|2) echo "self-verify (shadow): exit $code; report in $logs/self-verify/report.json"; return 0 ;;
    *) return "$code" ;;
  esac
}

results=()
failed=0
ran=0
for j in "${jobs[@]}"; do
  fn="job_${j//-/_}"
  if ! declare -f "$fn" >/dev/null; then
    echo "unknown job: $j (jobs: ${all[*]})" >&2
    exit 2
  fi
  printf '%-16s ' "$j"
  start=$(date +%s)
  "$fn" >"$logs/$j.log" 2>&1
  code=$?
  secs=$(($(date +%s) - start))
  case $code in
    0) status=passed; ran=$((ran + 1)) ;;
    77) status="skipped: $(tail -1 "$logs/$j.log" | sed 's/^skip: //')" ;;
    *) status="FAILED (exit $code; $logs/$j.log)"; failed=$((failed + 1)); ran=$((ran + 1)) ;;
  esac
  printf '%5ss  %s\n' "$secs" "$status"
  results+=("$j: $status")
done

{
  echo "commit $sha${dirty:+ (uncommitted changes)}"
  echo "date $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf '%s\n' "${results[@]}"
} >"$logs/summary.txt"

if [ "$failed" -gt 0 ]; then
  echo "local CI: $failed job(s) failed"
  exit 1
fi
if [ -n "$dirty" ]; then
  echo "local CI: passed, but the tree has uncommitted changes, so $sha is not marked"
elif [ "$ran" -gt 0 ]; then
  mkdir -p "$(git rev-parse --git-dir)/ci-local"
  cp "$logs/summary.txt" "$(git rev-parse --git-dir)/ci-local/$sha"
  echo "local CI: passed; $sha marked"
fi
