# Lexical and symbol search (BP-09)

The search every later layer must beat:
- an indexed regular-expression search;
- a ranked search that understands code tokens;
- a fast symbol lookup.

Code: `crates/cerag-lexical`. Index design: [ADR 0014](adr/0014-lexical-index.md).

## Index

- **Per-file documents.** Each blob gets one lexical document, computed from its text with secret ranges
  masked, so neither search nor the index ever holds a secret (C-05). It contains:
  - folded trigrams;
  - term frequencies for eight fields: definitions, references, signatures, path, documentation,
    comments, strings and code body (comments and strings are blanked out of the body);
  - symbol entries.
- **Shards.** Up to 8,192 files of a generation form one shard. The generation record lists its shards,
  and an existing generation's shards are reused when the same commit is indexed again.
- **Policy** (ING-011):
  - ignored files are absent;
  - sensitive and binary files are searchable by path only;
  - oversize files keep only their symbols;
  - lockfiles are path only until dependency parsing exists.

## Query paths

| Mode | How |
|---|---|
| `literal` | Trigrams of the folded literal, then candidates verified on masked text. `-i` for any case, `-w` for whole words. |
| `regex` | The expression is planned into a trigram AND/OR query, as in Google Code Search, then candidates are checked with the `regex` crate (linear time, compiled-size limit). |
| `ranked` | BM25F with per-field weights (definitions 5, signatures 3, path 3, references 1.5, docs 1.5, body 1, comments 0.8, strings 0.6), stemming on natural-language fields only, keywords down-weighted to 0.3. |
| `symbol` | FSTs over names, qualified names, subtokens and camel-case abbreviations. Tiers: exact, then prefix, then subtoken, then abbreviation, then fuzzy (Levenshtein 1 or 2). Qualified suffixes such as `Store::new` also match. |

**The planner is sound:** every string the expression can match satisfies the trigram query. The index
narrows candidates and never loses a match.

**Ranking signals** (RET-013):
- the text score;
- a match on a definition (×1.5) or in the path (×1.2);
- an exact multi-part identifier (×1.2);
- class penalties: test ×0.8, generated ×0.5, vendored ×0.4, docs ×0.9 (C-34);
- `--focus` proximity, up to ×1.5.

Symbols rank public over private and non-test over test. Ties break by path and line. Recency and
inbound-reference counts arrive with history (BP-16) and the graph (BP-14).

**Post-processing** (RET-014):
- each match is expanded to its smallest enclosing symbol, up to 60 lines, or ±2 lines;
- overlapping ranges are merged;
- identical blobs collapse into one hit that lists the other paths.

**Limits** (SEC-050, C-35):
- the linear-time engine;
- a 1 MiB compiled-pattern limit;
- a 2 s deadline;
- 20 matches kept per file;
- 200 verified files with matches, split evenly across shards so results do not depend on thread timing;
- 50 results.

**Generated fields** (BP-53, opt-in). With `CERAG_DERIVED=descriptions`, Concept and Change routes
also fuse a BM25 field over generated, cited chunk descriptions. A hit counts only while its file has
the blob the description cites; results show code, never the generated text. See
[evidence-linked generated knowledge](derived-knowledge.md).

**Live scan** (RET-015). `--worktree` indexes the working tree in memory, with the same classification,
masking and parsing, and returns the same result shape.

## CLI

```
cerag search QUERY [--mode literal|regex|ranked|symbol] [-i] [-w] [--path GLOB]... [--lang L]...
                   [--exclude test|generated|vendored|docs]... [--kind K]... [--focus PATH]...
                   [--limit N] [--repo DIR] [--worktree]
```

Each hit prints a citation (`path:start-end@commit`), its score and reason, then its lines through
`ContentView`: secrets redacted, hidden characters visible.

## Evidence

| Claim | Test |
|---|---|
| No false negatives: 10,000 random regular expressions over random documents (393,480 pairs, 118,991 matches), case-sensitive and not | `tests/oracle.rs` |
| Catastrophic-backtracking patterns run in bounded time; oversized patterns are refused; the deadline stops a search | `tests/search.rs` |
| Definitions outrank mentions; class penalties; identical blobs collapse; expansion to the enclosing function | `tests/search.rs`, `crates/cerag-cli/tests/index.rs` |
| Symbol tiers, abbreviations, qualified suffixes, signature and summary in results | `tests/search.rs` |
| Search can neither find nor show a seeded secret; secrets are not indexed terms | `crates/cerag-catalog/tests/leak.rs` |
| Deterministic shards | `tests/search.rs` |
| Latency | below |

## Latency

**Corpus.** The 13,194 text files (153.6 MB) of the local cargo registry, real Rust, C and other code,
were each parsed once. Copies were then added under different prefixes until the index held 100,000 files
in 13 shards, the class M file-count ceiling. Copies share one lexical document, as content addressing
does.

**Setup.** Apple M1 (8 cores, 16 GB), release build, warm index in memory, measured in process
(`tests/latency.rs`). Index sizes: trigram postings 127 MB, term postings 227 MB, symbol FSTs 65 MB. Parse
plus lexical documents took 74 s and shard build 60 s.

| Query | n | p50 ms | p95 ms | NFR-001 p95 |
|---|---|---|---|---|
| Literal | 300 | 16.1 | 115.7 | 300 |
| Literal, case-insensitive | 100 | 11.9 | 70.4 | 300 |
| Regex | 100 | 60.8 | 155.6 | 300 |
| Symbol (exact, prefix and fuzzy mixed) | 300 | 19.5 | **102.9** | 100 |
| Ranked (BM25F) | 100 | 91.2 | 420.7 | 500 (hybrid) |

**How these numbers were reached.** The first measurement missed every objective except case-insensitive
literal:

| Query | First p95 | Cause | Fix |
|---|---|---|---|
| Symbol | 643 ms | The fuzzy automaton was rebuilt for each shard | Build each automaton once |
| Ranked | 5.8 s | A full hit was built for every scoring document | Dense scoring, then hits only for the top results |
| All modes | (contributes to all) | Shards were searched one after another | Search shards in parallel |

**After that.** Fuzzy matching was made to run only when the better tiers cannot fill the results, which
only removes work. That change was not cleanly re-measured: the follow-up run was on a machine with a load
average of 13 (a VM and a simulator were running), and every mode was 3–4× slower, including untouched
literal search. Symbol p95 stays an open item until it is measured on an idle reference machine and on
the pilot repositories.

## Known gaps

- Sparse n-grams (ING-092, P1) are not built. They are compared with trigrams once pilot repositories exist.
- Postings are per file, not positional. Positions come from verifying candidates.
- Shards load into memory; a memory-mapped format is the next step for server mode.
- Recency and inbound-reference signals need history (BP-16) and the graph (BP-14).
- Quotas and rate limits (SEC-052, SEC-054) belong to server mode.
