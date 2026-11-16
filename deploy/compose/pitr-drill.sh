#!/bin/sh
# Point-in-time recovery drill for the compose Postgres (BP-22, INC-064, NFR-032).
#
#   deploy/compose/pitr-drill.sh [compose project]     # default project: cerag-bp22
#
# 1. Takes a base backup of the running Postgres into the WAL archive volume.
# 2. Writes a row, notes the time, then writes a second row.
# 3. Forces the WAL segment out to the archive (as archive_timeout would within 60 seconds).
# 4. Restores the base backup into a new container and replays the archive up to the noted time.
# 5. Checks the restored database has the first row and not the second, then removes the container.
#
# The drill writes only to its own table (pitr_drill) in the running database.
set -eu
project=${1:-cerag-bp22}
here=$(cd "$(dirname "$0")" && pwd)
compose="docker compose -p $project -f $here/compose.yaml"
image=postgres:17-alpine
volume=${project}_wal-archive
restore=${project}-pitr-restore
psql() { $compose exec -T postgres psql -U cerag -d cerag -At -v ON_ERROR_STOP=1 "$@"; }

stamp=$(date -u +%Y%m%dT%H%M%S)
base=/wal-archive/base-$stamp
echo "1. base backup into $base"
$compose exec -T -u postgres postgres pg_basebackup -U cerag -D "$base" -X none -c fast >/dev/null

echo "2. writes before and after the recovery target"
psql -c "CREATE TABLE IF NOT EXISTS pitr_drill (run TEXT, step TEXT, at TIMESTAMPTZ DEFAULT clock_timestamp())" >/dev/null
psql -c "INSERT INTO pitr_drill (run, step) VALUES ('$stamp', 'before')" >/dev/null
sleep 1
target=$(psql -c "SELECT clock_timestamp()")
sleep 1
psql -c "INSERT INTO pitr_drill (run, step) VALUES ('$stamp', 'after')" >/dev/null
echo "   recovery target: $target"

echo "3. archive the current WAL segment"
psql -c "SELECT pg_switch_wal()" >/dev/null
for _ in $(seq 1 30); do
  pending=$(psql -c "SELECT last_archived_wal < pg_walfile_name(pg_current_wal_lsn()) OR last_archived_wal IS NULL FROM pg_stat_archiver")
  [ "$pending" = "f" ] && break
  sleep 1
done
psql -c "SELECT 'archived ' || archived_count || ', failed ' || failed_count || ', last ' || last_archived_wal FROM pg_stat_archiver" | sed 's/^/   /'

echo "4. restore into a fresh container and replay to the target"
docker rm -f "$restore" >/dev/null 2>&1 || true
started=$(date +%s)
docker run -d --name "$restore" -v "$volume:/wal-archive:ro" -e POSTGRES_PASSWORD=unused \
  --entrypoint /bin/sh "$image" -c "
    set -e
    mkdir -p /restore && cp -a $base/. /restore/ && rm -f /restore/postmaster.pid
    chown -R postgres:postgres /restore && chmod 700 /restore
    touch /restore/recovery.signal && chown postgres:postgres /restore/recovery.signal
    exec gosu postgres postgres -D /restore -c archive_mode=off -c listen_addresses='' \
      -c \"restore_command=cp /wal-archive/%f %p\" \
      -c \"recovery_target_time=$target\" -c recovery_target_action=promote" >/dev/null
rpsql() { docker exec -u postgres "$restore" psql -U cerag -d cerag -At "$@"; }
for _ in $(seq 1 60); do
  if [ "$(rpsql -c 'SELECT NOT pg_is_in_recovery()' 2>/dev/null || true)" = "t" ]; then break; fi
  sleep 1
done
took=$(( $(date +%s) - started ))

echo "5. check the restored state"
rows=$(rpsql -c "SELECT string_agg(step, ',' ORDER BY at) FROM pitr_drill WHERE run = '$stamp'")
schema=$(rpsql -c "SELECT max(version) FROM schema_migrations")
docker logs "$restore" 2>&1 | grep -E "recovery stopping|archive recovery complete" | sed 's/^/   /' || true
docker rm -f "$restore" >/dev/null
if [ "$rows" = "before" ]; then
  echo "PASS: restored to $target in ${took}s; rows: $rows; catalogue schema version: $schema"
else
  echo "FAIL: expected rows 'before', got '$rows'"
  exit 1
fi
