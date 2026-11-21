#!/bin/sh
# Verifies a CERAG attestation without CERAG (BP-40: VER-090, VER-092; control C-44): the DSSE
# signature with OpenSSL 3, the subject against the patch, and optionally the report's digest.
# Needs only OpenSSL 3 and Python 3's standard library.
#
# Usage: scripts/verify-attestation.sh ATTESTATION PATCH PUBLIC_KEY_PEM [REPORT]
# Exit 0 when valid, 1 when not.
set -eu
[ $# -ge 3 ] || { echo "usage: $0 ATTESTATION PATCH PUBLIC_KEY_PEM [REPORT]" >&2; exit 2; }
att=$1 patch=$2 key=$3 report=${4:-}

ossl=${OPENSSL:-openssl}
if ! "$ossl" version 2>/dev/null | grep -q '^OpenSSL 3'; then
  for c in /opt/homebrew/opt/openssl/bin/openssl /usr/local/opt/openssl/bin/openssl; do
    if [ -x "$c" ] && "$c" version | grep -q '^OpenSSL 3'; then ossl=$c; break; fi
  done
fi
"$ossl" version | grep -q '^OpenSSL 3' || { echo "OpenSSL 3 is required (LibreSSL cannot verify raw Ed25519)" >&2; exit 2; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

# Decode the envelope, write the pre-authentication encoding and the signature, check the subject.
python3 -I - "$att" "$patch" "$tmp" "$report" <<'EOF'
import base64, hashlib, json, sys
att, patch, tmp, report = sys.argv[1:5]
env = json.load(open(att))
if env.get("payloadType") != "application/vnd.in-toto+json" or len(env.get("signatures", [])) != 1:
    sys.exit("INVALID: not a single-signature in-toto DSSE envelope")
payload = base64.b64decode(env["payload"])
pt = env["payloadType"].encode()
pae = b"DSSEv1 %d %s %d %s" % (len(pt), pt, len(payload), payload)
open(tmp + "/pae", "wb").write(pae)
open(tmp + "/sig", "wb").write(base64.b64decode(env["signatures"][0]["sig"]))
st = json.loads(payload)
want = hashlib.sha256(open(patch, "rb").read()).hexdigest()
got = [s.get("digest", {}).get("sha256") for s in st.get("subject", [])]
if want not in got:
    sys.exit("INVALID: the patch is not this attestation's subject (sha256 %s)" % want)
if report:
    r = hashlib.sha256(open(report, "rb").read()).hexdigest()
    if st["predicate"].get("report_sha256") != r:
        sys.exit("INVALID: the report is not the one this attestation signed")
p = st["predicate"]
print("statement: verdict %s, base %s, run %s, predicate %s" % (p.get("verdict"), p.get("base_commit"), p.get("run_id"), st.get("predicateType")))
EOF

if "$ossl" pkeyutl -verify -pubin -inkey "$key" -rawin -in "$tmp/pae" -sigfile "$tmp/sig" >/dev/null 2>&1; then
  echo "valid: signature verified by $("$ossl" version)"
else
  echo "INVALID: signature"
  exit 1
fi
