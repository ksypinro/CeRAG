#!/bin/sh
# Development TLS certificates for the compose services (BP-22, SEC-061 in transit): a private
# certificate authority and a server certificate for localhost and 127.0.0.1, signed by it.
#
#   deploy/compose/dev-certs.sh            # writes deploy/compose/certs/
#
# With certs/ in place, Postgres and MinIO serve TLS; clients trust the authority through
# `sslrootcert=deploy/compose/certs/ca.pem` (Postgres) or `ca_file` (object storage). The keys are for
# development only and are ignored by Git.
set -eu
dir=${1:-$(dirname "$0")/certs}
mkdir -p "$dir"
cd "$dir"
openssl req -x509 -newkey rsa:2048 -nodes -sha256 -days 3650 \
  -keyout ca.key -out ca.pem -subj "/CN=CERAG development CA" \
  -addext "basicConstraints=critical,CA:TRUE" -addext "keyUsage=critical,keyCertSign,cRLSign" 2>/dev/null
openssl req -newkey rsa:2048 -nodes -sha256 -keyout server.key -out server.csr \
  -subj "/CN=localhost" 2>/dev/null
cat > server.ext <<'EXT'
subjectAltName=DNS:localhost,IP:127.0.0.1
basicConstraints=critical,CA:FALSE
keyUsage=critical,digitalSignature,keyEncipherment
extendedKeyUsage=serverAuth
EXT
# 365 days: Apple's verifier rejects longer-lived TLS server certificates.
openssl x509 -req -sha256 -days 365 -in server.csr -CA ca.pem -CAkey ca.key -CAcreateserial \
  -out server.pem -extfile server.ext 2>/dev/null
# MinIO reads public.crt and private.key from its certificate directory.
cp server.pem public.crt
cp server.key private.key
chmod 600 ca.key server.key
# MinIO may run as a non-root user and reads the key from a read-only mount.
chmod 644 private.key
rm -f server.csr server.ext ca.srl
echo "certificates in $(pwd)"
