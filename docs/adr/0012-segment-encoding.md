# 0012. Segment encoding: versioned header, postcard body, zstd compression

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan Section 5.3, "Segment encoding"
- **Owners:** Indexing lead
- **Review date:** BP-08 exit, when fact-segment read latency is measured

## Context

Every derived artefact (fact segments, manifest nodes, index shards) is stored by content key. The format
must detect corruption, allow schema evolution, and read fast enough for query paths.

## Options

| Option | Pros | Cons |
|---|---|---|
| Header + `postcard` + zstd | Small, simple, serde-based, deterministic | Full decode on read; no zero-copy |
| Header + `rkyv` + zstd | Zero-copy reads after decompression | More complex types; alignment rules; harder schema evolution |
| FlatBuffers | Zero-copy, cross-language | Separate schema language and code generation |

## Decision

Each stored object is: magic `CRSG`, format version (u16), codec (u8, 1 = zstd), BLAKE3 checksum of the
uncompressed payload, uncompressed length (u64), then the compressed payload. Payloads are `postcard`
encodings of serde types. Readers verify the checksum and refuse unknown format versions.

## Consequences

Switching a payload type to `rkyv` later only needs a new format version; old objects stay readable.
BP-08 measures fact-segment read latency and revisits this if it misses the target.
