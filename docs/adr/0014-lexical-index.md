# 0014. Lexical index: in-house trigram and BM25F shards in the segment store

- **Status:** Accepted
- **Date:** 2026-11-13
- **Decision:** implementation plan BP-09, "Trigram index", "BM25F", "Symbol index"
- **Owners:** Retrieval lead
- **Review date:** BP-22 (server catalogue), or when a shard exceeds memory targets

## Context

BP-09 needs indexed regex search, a ranked search over code-aware fields, and symbol lookup. The plan
proposed tantivy for BM25F and memory-mapped trigram files.

## Options

| Option | Pros | Cons |
|---|---|---|
| tantivy for ranked search, separate trigram files | Mature, fast, many features | Large dependency tree; scores BM25 per field and sums them, not BM25F; its own storage and merge policy beside the segment store; harder to keep deterministic and content-addressed |
| In-house (chosen) | True BM25F (per-field weighted, length-normalised term frequency, one saturation); one deterministic shard format stored by content in the segment store; small dependency set (`fst`, `regex-syntax`) | We own the code and its performance |

## Decision

- A **lexical document** per blob holds:
  - folded trigrams;
  - term frequencies for eight fields: definitions, references, signatures, path, documentation,
    comments, strings and body;
  - symbol entries.

  It is computed from secret-masked text and stored by blob, facts and classifier version.
- A **shard** per 8,192 files of a generation holds:
  - a document table;
  - trigram and term postings as delta varints in one byte array each;
  - field statistics;
  - four FSTs for symbols: name, qualified name, subtoken and abbreviation.

  Shards are stored by content hash, and the generation record lists them.
- **Shards are loaded into memory** (decompressed), not memory-mapped. Our sealed objects are compressed
  and checksummed. Postings stay compact in memory and are decoded per query.
- **Postings are per file, not positional.** Exact positions come from verifying candidates with the real
  expression, which also gives line numbers for snippets.

## Consequences

- One storage system, one GC, deterministic and reproducible shards.
- Load time grows with shard size. A memory-mapped, uncompressed shard format is the next step if load
  time matters (server mode, BP-22).
- Ranking and tokenisation are ours to tune against the evaluation set.
