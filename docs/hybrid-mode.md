# Hybrid segment reuse

Hybrid mode reuses selected per-file CAS objects from a reviewed base commit.
It is opt-in. A proof of possession and the caller's current repository read
scope are both required. Existing local and server search entry points keep
their current behaviour.

## Publish and pull

1. A trusted publisher indexes a reviewed base with
   `cerag index CHECKOUT --name HOST/OWNER/REPO`.
2. On the publisher's machine, put a random 32-byte key in a private file
   encoded as 64 hex digits. The publisher and the authorized clients share
   this path key. Use separate keys across tenants. Run:

   ```sh
   cerag hybrid publish --repo HOST/OWNER/REPO --tenant TENANT \
     --generation GENERATION --root CHECKOUT --key PATH_KEY --out SNAPSHOT
   ```

3. Provision the immutable snapshot in a tenant-specific, private server
   directory. The package contains indexed base blob bytes, opaque path metadata
   and sealed per-file segments. Apply the tenant's storage encryption and
   retention controls to this directory. The hybrid process needs only the
   snapshot and the authorization catalogue. It uses the existing BP-24
   token validation, mirrored ACL and sensitive-repository checks.

   ```sh
   cerag hybrid serve --config SERVER_TOML --snapshot SNAPSHOT --listen 127.0.0.1:7444
   ```

4. Terminate TLS in front of the loopback service and supply a user access
   token through `CERAG_HYBRID_TOKEN`. The client names local working-tree
   files. It reads regular files without following symlinks and caches verified
   CAS entries for later local indexing with compatible extractor settings.

   ```sh
   cerag hybrid pull --url HTTPS_ENDPOINT --repo HOST/OWNER/REPO \
     --generation GENERATION --root CHECKOUT --key PATH_KEY \
     --file src/lib.rs --file src/search.rs
   ```

The package includes scans, facts and chunk boundaries. The existing local
indexer computes the lexical index, graph, and manifest from its own checkout.
It can skip deriving matching per-file objects. The publisher skips overlays,
symlinks, submodules, LFS pointers, binary files, ignored and sensitive files,
incomplete or secret-bearing scans, suspicious text, generated and vendored
files. Publication copies objects only for eligible paths, with a 2 MiB blob
limit and a 1 MiB total sealed segment limit per file. Tags are capped at
4 KiB. Pull sends opaque tags and digests computed from local bytes. The
trusted snapshot provisioning step supplies the indexed bytes for verification.

## Protocol

| Endpoint | Request | Response |
|---|---|---|
| `POST /hybrid/challenge` | Repository and generation | A random 32-byte nonce, under a 60-second lifetime |
| `POST /hybrid/pull` | Same scope, nonce, and up to 16 tag/proof pairs | Sealed objects for the proven files still in read scope |

The server binds the nonce to the OAuth user and the configured tenant,
repository and immutable generation. It checks current access at redemption
and consumes the nonce atomically before verifying the batch. A denied scope
and a missing scope have the same response. Invalid proofs, modified copies,
absent paths and excluded paths omit the entry without echoing it.
Restarts discard pending nonces. Use a single instance per snapshot or keep
challenge and pull on the same instance.

The proof is keyed BLAKE3 over the full file. A domain-separated nonce key is
further bound to the opaque path tag. The server checks it against the
snapshot's indexed bytes. The client never submits a CAS key to retrieve it
directly. Audit records contain actor, operation and outcome. Error bodies
are empty and neither the paths, proof values nor objects are logged.

The publisher and client derive a repository key from the client-held
secret. They hash each length-framed path prefix under that repository key.
Shared directories have shared tokens. The tokens reveal no key for guessing
a child name. The manifest holds no plaintext path metadata. The service
withholds directory listings. Version changes use a new snapshot.

## Trust and limits

The transport assumes trusted publishers, a trusted segment server, and
authenticated TLS outside loopback. Keep hybrid snapshots separate from
ordinary server indexes and mirrors, which use plaintext paths. Repository
name, generation, file count, directory shape, sizes and content equality
remain observable to the server. Source bytes and per-file facts may contain
path literals written in the source. Path obfuscation protects path metadata.

Anyone who knows a file's exact bytes can prove possession. Proof does not
establish copyright, checkout provenance, or immunity from guessing a small
file. The ACL remains necessary even for an identical copy. Repository ACLs
apply to the entire batch. Publication eligibility also denies excluded
files within the repository. The catalogue has repository ACLs and does not
express per-file user grants.

A local cache can keep objects already received by an authorized reader.
Revocation stops future pulls after the permission mirror updates. Remove
retired or deleted snapshot directories and manage their backups alongside
the tenant's deletion and retention processes. Live integration with
repository purge and automated snapshot publication remain open.
