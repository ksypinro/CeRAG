#!/bin/sh
# Runs as root before the official entrypoint drops to the postgres user (deploy/compose/compose.yaml).
set -eu
chown postgres:postgres /wal-archive
if [ -f /certs/server.pem ] && [ -f /certs/server.key ]; then
  install -o postgres -g postgres -m 0644 /certs/server.pem /var/lib/postgresql/server.pem
  install -o postgres -g postgres -m 0600 /certs/server.key /var/lib/postgresql/server.key
  set -- "$@" -c ssl=on -c ssl_cert_file=/var/lib/postgresql/server.pem \
    -c ssl_key_file=/var/lib/postgresql/server.key
fi
exec docker-entrypoint.sh "$@"
