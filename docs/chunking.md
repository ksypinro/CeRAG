# Chunking and situating headers (BP-28)

Cut code into chunks that follow its structure, each with enough context to be understood alone
(RET-030 to RET-032). Chunks are what the dense indexes embed (BP-29, BP-30). Today they also feed a
`header` field in the lexical index.

Code:
- `crates/cerag-chunk`: the chunker, the text chunker, headers and chunk IDs.
- `crates/cerag-parse/src/extract.rs`: chunk boundaries computed in the parser worker, from the tree it
  already holds.
- `crates/cerag-catalog/src/ingest.rs`: a chunk set per blob, and the header text in the lexical
  document.
- `crates/cerag-lexical`: the ninth BM25F field, `header`.
- `crates/cerag-cli/src/chunk_cmd.rs`: `cerag debug chunks | chunk-stats | header-ablation`.

## Split, then merge (RET-030)

Sizes are in tokens: a target of 400, a maximum of 800 and a minimum of 50. They are configuration,
tuned in BP-31.

```text
chunk(file):
  if tokens(file) <= max: one chunk
  pieces = split(root)                  # each child that fits is a piece;
                                         # a larger child is split at its own children, recursively;
                                         # a leaf still too large is cut into line windows
  chunks = merge(pieces)                 # greedy: join the next piece while within the target,
                                         # or while the chunk is under the minimum and within the maximum
  tile(chunks)                           # the text between pieces joins the next chunk, so chunks
                                         # cover the file from its first byte to its last
```

- **Where boundaries fall.** Every boundary is a node boundary. A statement or declaration is cut only
  when it alone is larger than the maximum (a 2,000-token function is split between its statements).
  Nodes nested deeper than 256 levels are windowed rather than recursed into.
- **Where it runs.** Boundaries are computed in the sandboxed parser worker, where the syntax tree
  already exists. They are stored in the file's facts (`FactSegment::chunks`, facts version 5). Nothing
  outside the sandbox parses repository content with a grammar.
- **Token counts** are an estimate until the model gateway's tokenizers arrive (BP-29). A run of
  letters, digits and underscores counts one token per four characters; any other non-space
  character counts one.

## Tier 3 files and documentation (RET-031)

Files without a grammar, and documentation, are chunked from their text:
1. **Sections.** Markdown, reStructuredText and AsciiDoc start a section at each heading (not inside a
   fenced block).
2. **Blocks.** A section larger than the maximum splits into blank-line blocks, merged greedily as
   above.
3. **Windows.** A block still too large becomes line windows of about the target, overlapping by at
   least 50 tokens of whole lines: the last resort.

## Situating headers (RET-032)

Every chunk has a deterministic header:

```text
path: app/gateway.py
language: python
namespace: …              (the innermost namespace, module or package, when there is one)
in: class PaymentGateway  (the enclosing types and functions, outermost first, as signatures)
in: def settle(self, invoice, amount)
imports: json, decimal    (the file's imports, the first 12, then "(+N more)")
```

The header is embedded with its chunk's content (`embedding_text`: header, a blank line, content) and
indexed. It is never part of what tools return as content.

**The `header` field.** The lexical document of a file gets a ninth BM25F field. It holds, once per
chunk, what situates that chunk (namespace, enclosing signatures, imports). The path and language are
left out because they are already fields. The field's weight is 1.0 (`WEIGHTS`).

**Storage.**
- **Chunk sets.** Each blob gets one chunk set: its chunks with byte and line ranges, tokens, kind,
  namespace and enclosing signatures, plus its imports. It is stored as the file's `chunks` segment, so
  garbage collection keeps it with the generation.
- **Headers.** They need the path, so they are rendered on use (`Header::of`).
- **Chunk IDs** are a hash of the blob ID, the byte range and the chunker version.
- **Versions.** The lexical version is now 2 and the facts version 5, so a first index after upgrading
  rebuilds both.

## Evidence

| Claim | Evidence |
|---|---|
| **All 10 Tier 1 languages** (TypeScript, JavaScript, Python, Java, Kotlin, Go, Rust, C, C++, C#) chunk within the size window on a file with a 2,000-token function and 60 small definitions. Chunks tile the file; none is over 800 tokens; none under 50 could have merged; no boundary falls inside a statement or declaration of 800 tokens or less (checked against the parse tree). Golden chunk sets per language | `crates/cerag-parse/tests/chunks.rs`, `tests/golden-chunks/` |
| **Split-then-merge, windows, text chunking, headers** | `crates/cerag-chunk` unit tests |
| **Chunk sets at ingest:** Python chunks situated by their class with the file's imports; the header field counts the class once per situated chunk; Markdown chunked at headings | `crates/cerag-catalog/tests/chunks.rs` |

**This repository** (release build, 4,700 chunks; `cerag debug chunk-stats`).

| Language | Chunks | p50 tokens | p95 | Max | Over 800 | Windows |
|---|---|---|---|---|---|---|
| Rust | 3,367 | 366 | 664 | 800 | 0 | 9 |
| Python | 292 | 344 | 687 | 783 | 0 | 0 |
| Markdown | 902 | 350 | 643 | 799 | 0 | 130 |
| Text (Tier 3) | 614 | 367 | 510 | 788 | 0 | 410 |
| HTML | 395 | 373 | 534 | 673 | 0 | 385 |

- **Rust windows.** The 9 are leaves larger than the maximum: string literals and constant tables.
- **Text, HTML and Markdown windows.** They come from long lines and tables without blank lines (JSON
  Lines, the requirement book's HTML).

**The `header` field ablation** (`cerag debug header-ablation`). Ranked search on this repository's
history: each commit's subject is a query, and the indexed files it changed are the relevant set.

| Header weight | Recall@10 | Recall@20 | MRR |
|---|---|---|---|
| 0 (off) | 0.221 | 0.340 | 0.926 |
| 1 (default) | 0.220 | 0.343 | 0.926 |
| 2 | 0.220 | 0.345 | 0.929 |

26 queries (commits of up to 60 files). With commits of up to 200 files (31 queries), MRR is 0.938 off
and 0.938 at the default.

**How to read it.** On lexical retrieval the field changes almost nothing:
- the headers mostly repeat identifiers the file's other fields already hold;
- commit subjects are short prose.

The field is kept at weight 1.0, which costs nothing measurable. Its intended effect is on embeddings
(RET-032), which BP-30's ablation measures. This query set is small and was not built for the purpose.
A B1 ablation on labelled retrieval tasks (EVAL) remains the real measure.
