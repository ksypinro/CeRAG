#!/bin/sh
# Point-in-time recovery drill for the compose Postgres (BP-22, INC-064, NFR-032).
#
#   deploy/compose/pitr-drill.sh [compose project] [catalogue schema]
# Defaults: cerag-bp22 project, public schema (used by the migration test).
#
# 1. Takes a base backup of the running Postgres into the WAL archive volume.
# 2. Writes a row, notes the time, then writes a second row.
# 3. Forces the WAL segment out to the archive (as archive_timeout would within 60 seconds).
# 4. Restores the base backup into a new container and replays the archive up to the noted time.
# 5. Checks the restored rows, schema version and ref pointers, then removes the container.
#
# The drill writes only to its own table (pitr_drill) in the running database.
set -eu
project=${1:-cerag-bp22}
schema=${2:-public}
if [ "$schema" != public ] && {
  [ "${#schema}" -ne 28 ] || ! printf '%s\n' "$schema" | grep -Eq '^cerag_t_[a-f0-9]{20}$'
}; then
  echo "FAIL: expected the public schema or a CERAG tenant schema" >&2
  exit 1
fi
here=$(cd "$(dirname "$0")" && pwd)
image=postgres:17-alpine
volume=${project}_wal-archive
restore=${project}-pitr-restore
compose() { docker compose -p "$project" -f "$here/compose.yaml" "$@"; }
psql() { compose exec -T postgres psql -U cerag -d cerag -At -v ON_ERROR_STOP=1 "$@"; }
catalogue_sql="SELECT (SELECT max(version) FROM $schema.schema_migrations), count(*),
  md5(COALESCE(string_agg(concat_ws('|', repo_id, ref_name, generation_id, version),
                         ',' ORDER BY repo_id, ref_name), ''))
  FROM $schema.ref_pointer"
expected=$(psql -c "$catalogue_sql")
schema_version=$(printf '%s' "$expected" | cut -d'|' -f1)
refs=$(printf '%s' "$expected" | cut -d'|' -f2)
if [ -z "$schema_version" ] || { [ "$schema" != public ] && [ "$refs" -eq 0 ]; }; then
  echo "FAIL: the source catalogue is not initialized with the expected fixture" >&2
  exit 1
fi

stamp=$(date -u +%Y%m%dT%H%M%S)
base=/wal-archive/base-$stamp
echo "1. base backup into $base"
compose exec -T -u postgres postgres pg_basebackup -U cerag -D "$base" -X none -c fast >/dev/null

echo "2. writes before and after the recovery target"
psql -c "CREATE TABLE IF NOT EXISTS pitr_drill (run TEXT, step TEXT, at TIMESTAMPTZ DEFAULT clock_timestamp())" >/dev/null
psql -c "INSERT INTO pitr_drill (run, step) VALUES ('$stamp', 'before')" >/dev/null
sleep 1
target=$(psql -c "SELECT clock_timestamp()")
sleep 1
psql -c "INSERT INTO pitr_drill (run, step) VALUES ('$stamp', 'after')" >/dev/null
echo "   recovery target: $target"

echo "3. archive the current WAL segment"
wal=$(psql -c "SELECT pg_walfile_name(pg_switch_wal() - 1)")
archived=false
for _ in $(seq 1 30); do
  if compose exec -T postgres test -f "/wal-archive/$wal"; then
    archived=true
    break
  fi
  sleep 1
done
psql -c "SELECT 'archived ' || archived_count || ', failed ' || failed_count || ', last ' || last_archived_wal FROM pg_stat_archiver" | sed 's/^/   /'
if [ "$archived" = "false" ]; then
  echo "FAIL: WAL segment $wal was not archived within 30 seconds"
  exit 1
fi

echo "4. restore into a fresh container and replay to the target"
started=$(date +%s)
docker run -d --pull=never --network=none --name "$restore" -v "$volume:/wal-archive:ro" -e POSTGRES_PASSWORD=unused \
  --entrypoint /bin/sh "$image" -c "
    set -e
    mkdir -p /restore && cp -a $base/. /restore/ && rm -f /restore/postmaster.pid
    chown -R postgres:postgres /restore && chmod 700 /restore
    touch /restore/recovery.signal && chown postgres:postgres /restore/recovery.signal
    exec gosu postgres postgres -D /restore -c archive_mode=off -c listen_addresses='' \
      -c \"restore_command=cp /wal-archive/%f %p\" \
      -c \"recovery_target_time=$target\" -c recovery_target_action=promote" >/dev/null
trap 'docker rm -f "$restore" >/dev/null' EXIT
trap 'exit 130' INT TERM
rpsql() { docker exec -u postgres "$restore" psql -U cerag -d cerag -At "$@"; }
promoted=false
for _ in $(seq 1 60); do
  if [ "$(rpsql -c 'SELECT NOT pg_is_in_recovery()' 2>/dev/null || true)" = "t" ]; then
    promoted=true
    break
  fi
  sleep 1
done
took=$(( $(date +%s) - started ))
if [ "$promoted" = "false" ]; then
  docker logs --tail 80 "$restore" >&2
  echo "FAIL: restored catalogue was not promoted within 60 seconds"
  exit 1
fi

echo "5. check the restored state"
rows=$(rpsql -c "SELECT string_agg(step, ',' ORDER BY at) FROM pitr_drill WHERE run = '$stamp'")
restored=$(rpsql -c "$catalogue_sql")
docker logs "$restore" 2>&1 | grep -E "recovery stopping|archive recovery complete" | sed 's/^/   /' || true
if [ "$rows" = "before" ] && [ "$restored" = "$expected" ]; then
  echo "PASS: restored to $target in ${took}s; rows: $rows; catalogue schema version: $schema_version; refs: $refs"
else
  echo "FAIL: expected rows 'before' and catalogue state '$expected', got '$rows' and '$restored'"
  exit 1
fi
