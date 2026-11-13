# Classification, secrets and Unicode (BP-07)

Every file is classified before anything else touches it (ING-010). Its content, when read, is scanned once
for encoding, generated-file markers, minified code, secrets and hazardous Unicode. Content leaves the
index only through `ContentView`, which redacts secrets and makes hidden characters visible.

Code: `crates/cerag-classify`. Rules: `rules/classify/{paths,headers,secrets}.yaml`, embedded in the binary.

## Classes

Classes are bits and are not exclusive. A file can be both `test` and `generated`.

| Class | Meaning | Policy (ING-011) |
|---|---|---|
| source | no other class | lexical, graph, embeddings; shown |
| test | test code or data | as source; shown with a label |
| generated | produced by a tool | lexical; definitions only; not embedded; collapsed |
| minified | a kind of generated | as generated |
| vendored | third-party code | lexical; definitions only; not embedded; hidden unless asked |
| lockfile | dependency lockfile | parsed for dependencies only; hidden |
| config | configuration and build files | lexical; keys as symbols; embedded |
| docs | documentation | lexical; headings as symbols; embedded |
| binary | not text | path only |
| sensitive | secret-bearing by name (`.env`, keys, credential stores) | path only; content never read |
| ignored | `.ceragignore`, `classification.ignore`, limits | absent; recorded so `explain` can say why |
| oversize | above 1 MiB | path and outline only (ING-014) |
| unscanned | not fully scanned (above 16 MiB, over the time budget, too many findings) | path only: fails closed |
| has-secrets | secret findings exist | content redacted on every output |
| unicode-hazard | invisible, bidirectional or mixed-script characters | rendered visibly |
| long-lines | a line above 2,000 characters | truncated in output with a marker |
| lfs-pointer | a Git LFS pointer | path only |

## Precedence

Each class is decided by its highest-precedence rule, and that rule is stored with the file:

0. limits (path depth 64, path length 4 KiB; a path that is not clean and repository-relative, meaning
   empty, rooted, with NUL, or with an empty, `.` or `..` component, is ignored before any rule sees it),
   `classification.ignore`, `.ceragignore`
1. `.cerag.yaml` `classification.{sensitive,generated,vendored}`
2. `.gitattributes`: `linguist-generated`, `linguist-vendored`, `linguist-documentation`, `binary`. These
   can also *unset* a class (`-linguist-generated`), which later rules cannot override. Deeper files win;
   within a file the last matching line wins, as in Git.
3. header markers in the first 2 KiB of text (`headers.yaml`)
4. known generator outputs (`paths.yaml`, stage `generator`)
5. path conventions (`paths.yaml`, stage `convention`)
6. content heuristics: binary detection, minified code, size, secrets, Unicode

An ignored file carries only the `ignored` class. `.cerag.yaml`, `.ceragignore` and `.gitattributes` are
read from the commit being indexed, never from a working tree.

Globs use Git semantics: `*` does not cross `/`, `**` does. Header markers count only inside comment
syntax, so prose *about* generated code does not match. Templates (`*.tmpl`, `templates/`, …) are skipped
for header markers because they contain the markers they will emit.

## Scans

A scan depends only on the blob bytes and the rules, so it is stored as a segment keyed by blob ID, scan
version and rules hash, and reused across paths and commits: a commit that changes one file scans one blob.
The rules hash is part of every generation's `extractor_set`, so a rule change rescans rather than reusing
stale results.

- **Encoding (ING-084).** UTF-8; UTF-8 with BOM; UTF-16 with BOM; otherwise ISO-8859-1 when the bytes are
  mostly printable; otherwise binary. NUL bytes in the first 8,000 bytes mean binary.
- **Minified code.** At least 1 KiB, and either an average line over 300 characters with under 12%
  whitespace, or a line over 2,000 characters with under 10% whitespace.
- **Secrets (ING-080).** One regex set (linear time) plus entropy checks and placeholder filters. A finding
  is a byte range in the decoded text, a line and column, and the rule ID. The value is never stored.
- **Unicode (ING-081).** Bidirectional controls, zero-width characters (and a byte-order mark after the
  start), tag characters, other invisible fillers, and identifiers mixing Latin, Cyrillic or Greek.
- **Limits (ING-082).** 16 MiB hard cap (not read above it), 2 s per scan, 10,000 secret findings, 1,000
  Unicode positions kept. Anything incomplete is `unscanned` and path-only.

Archives are never extracted, symlinks are never followed, and Git objects are read with a size cap, so
decompression bombs, symlink loops and archive path traversal have nothing to act on. Parser limits arrive
with the parsers in BP-08.

## ContentView

`Index::render` is the only function that returns file content. It reads the blob, decodes it, and builds a
`ContentView` from the stored scan and classes. The view:

- **refuses** ignored, sensitive, binary, LFS-pointer and unscanned files, and text whose length differs
  from its scan;
- **replaces** each secret range with `⟦redacted:<rule>⟧`, keeping the newlines inside it, so line numbers
  stay valid and only the value is hidden;
- **shows** hazardous characters as `⟦U+202E⟧`;
- **truncates** lines over 2,000 characters with `⟦line truncated: N chars⟧`.

Snippets, `open`, embeddings and prompts in later phases must go through it. Logs and spans never carry
content (the BP-05 redaction lint).

## Commands

```
cerag config check [PATH] --explain     classify a working tree: classes, rules, findings by position
cerag explain file FILE [--repo DIR]    one indexed file: classes, the rule behind each, policy, findings
cerag show FILE [--repo DIR] [--lines A:B]
                                         an indexed file through ContentView
```

## Evidence

| Claim | Test |
|---|---|
| No seeded secret reaches any store object, SQLite file, log, trace, report or rendered output | `crates/cerag-catalog/tests/leak.rs` |
| Every supported secret kind is caught and redacted with line structure kept (20 seeds) | `crates/cerag-classify/tests/secrets.rs` |
| Decoys (placeholders, env references) are not flagged | same |
| All Unicode fixtures flagged and rendered visibly; ordinary non-Latin text is not | `crates/cerag-classify/tests/unicode.rs` |
| Random and pathological input: no panics, bounded time, redaction holds; scans deterministic | `crates/cerag-classify/tests/robustness.rs`, fuzz targets `classify_scan`, `classify_path` |
| Precision and recall | [eval/classify-precision.md](eval/classify-precision.md) |
| Reasons are stored and queryable (ING-012); unchanged blobs are not rescanned | `leak.rs`, `crates/cerag-cli/tests/index.rs` |

## Known gaps

- Recall for generated and vendored files is below the exit target on the held-out set; see the precision
  report.
- Per-repository secret suppressions (the plan's fallback for false positives) are not built yet.
- `GENERATED_FROM` edges (ING-013) need the symbol graph.
- Manifest-declared vendoring (ING-010) is not detected.
