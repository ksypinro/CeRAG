#!/usr/bin/env bash
# Installs the pre-push hook that stands in for hosted CI: a push goes through only if every commit
# being pushed has passed local CI (scripts/ci-local.sh). A commit that has not is checked first, so
# run `make ci` before pushing to avoid the wait.
#
#   scripts/install-hooks.sh
#
# To push without the check: `git push --no-verify`, or CERAG_SKIP_LOCAL_CI=1 git push.
set -euo pipefail
cd "$(dirname "$0")/.."
hook="$(git rev-parse --git-path hooks)/pre-push"
cat >"$hook" <<'HOOK'
#!/usr/bin/env bash
# Installed by scripts/install-hooks.sh: local CI instead of hosted CI.
set -uo pipefail
[ "${CERAG_SKIP_LOCAL_CI:-}" = "1" ] && exit 0
root="$(git rev-parse --show-toplevel)"
marks="$(git rev-parse --git-dir)/ci-local"
zero=0000000000000000000000000000000000000000
while read -r local_ref local_sha remote_ref remote_sha; do
  [ "$local_sha" = "$zero" ] && continue          # a deletion
  [ -f "$marks/$local_sha" ] && continue           # already passed local CI
  if [ "$(git rev-parse HEAD)" != "$local_sha" ]; then
    echo "pre-push: $local_ref ($local_sha) has not passed local CI; check it out and run 'make ci'" >&2
    exit 1
  fi
  echo "pre-push: running local CI for ${local_sha:0:12} (make ci; skip with --no-verify)" >&2
  "$root/scripts/ci-local.sh" >&2 || exit 1
  [ -f "$marks/$local_sha" ] || { echo "pre-push: local CI did not mark $local_sha (uncommitted changes?)" >&2; exit 1; }
done
exit 0
HOOK
chmod +x "$hook"
echo "installed $hook"
