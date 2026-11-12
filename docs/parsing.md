# Parsing and facts (BP-08)

Source files become structured facts: an outline of symbols, identifier occurrences with roles, imports,
scopes with bindings, comment and string ranges, parse status and a line table. Facts feed the graph,
chunking and symbol search in later phases.

Code: `crates/cerag-parse` (registry, extraction, workers) and `crates/cerag-facts` (the segment
schema). Language packs: `languages/<lang>/`.

## Languages

| Tier | Languages | How |
|---|---|---|
| 1 | TypeScript (and TSX), JavaScript, Python, Java, Kotlin, Go, Rust, C, C++, C# | tree-sitter grammar, tags, imports and locals queries |
| 2 | Ruby, PHP, Bash | tree-sitter grammar, tags and imports queries |
| 2 | Swift, Scala, Dart, Elixir, Lua, SQL, Protocol Buffers, GraphQL, Thrift | line patterns (ING-024): definitions and imports, labelled `pattern` precision |
| 3 | Everything else that is text | lexical only |

Markdown code fences, `<script>` blocks in HTML, Vue, Svelte and Astro files, and Jupyter notebook code
cells are parsed in their own language; every range maps back to a byte offset in the host file (ING-025).
SQL inside string literals and template languages are not handled yet.

**Detection** (ING-009), in order:
1. `.gitattributes` `linguist-language=`
2. exact file name
3. extension
4. shebang, including `env -S` and versioned interpreters such as `python3.11`
5. vim or emacs modeline

`.h` files are C unless the content looks like C++. Tool results report each file's language and tier.

**Adding a language.** A pattern language needs only a directory under `languages/` and tests. A grammar
language also needs its grammar crate in `crates/cerag-parse/src/grammars.rs`. The build script embeds
the directory.

## The fact segment

| Field | What |
|---|---|
| `outline` | Symbols with kind (the 25 ING-022 kinds), name, qualified name, signature (declaration up to the body), visibility where the language expresses it, doc comment or docstring, name and body ranges, parent |
| `occurrences` | Every identifier with its role when syntax tells (`def`, `call`, `ref`, `impl`, `import`), its innermost enclosing symbol, and the binding it resolves to in this file |
| `imports` | Statement range and kind, specifier as written, names, alias, wildcard, re-export |
| `scopes` | The file, every symbol, and `@local.scope` nodes, each with the names bound in it (symbols and `@local.definition` locals) |
| `comments`, `strings` | Ranges, so ranking can weight them differently from code |
| `parse_status` | Error count and ranges, incomplete reason, depth truncation |
| `line_table` | Byte offset of each line start |

Every position is a byte offset into the original blob; nothing is normalised (ING-023).

Occurrences are dropped for oversize, generated, minified and vendored files, which keep only their
outline (ING-011, ING-014). Fact segments are stored by blob ID, language and extractor ID. The extractor
ID hashes the fact schema version, the grammar crate version and the language's pack, so changing one
language's queries invalidates only that language's segments (ING-026).

### Extraction details

- **Definitions** come from `tags.scm` captures `@definition.<kind>` with `@name`. Optional captures:
  - `@receiver` qualifies Go methods and Rust `impl` methods;
  - `@qualified` gives the full name of out-of-class C++ definitions.

  When two patterns match the same definition and name, the earlier pattern in the file wins.
- **Nesting** follows containment. A symbol's qualified name joins its parents' names with the language's
  separator.
- **Doc comments** are the comments directly above the definition, with no blank line between them and
  only attributes or decorators in the gap. Lookup starts from the outermost wrapper on the same line, so
  `export`, `type` and `const` are covered. Python uses docstrings.
- **Member names are not resolved against locals.** This covers attributes, properties, fields, and
  method names called on a receiver, so in `self.key = key` the attribute `key` is not taken for the
  parameter.
- **Constructors** do not bind their name, so a type name resolves to the type.
- **Error recovery** (ING-020) runs only when the parse has errors, so clean files never pay for it:
  1. Tree-sitter is error-tolerant, but its recovery can swallow later definitions into a broken one.
  2. Each top-level chunk that overlaps an error is re-parsed on its own. A chunk starts at a column-0
     line that begins a statement.
  3. Definitions the full parse missed are added, and the broken definition is cut where the chunk
     starts.

## Isolation and limits

See [ADR 0013](adr/0013-parser-isolation.md).

- **Workers.** `cerag index` parses in sandboxed worker processes (`cerag __parse-worker`):
  - resource limits: no core dumps, CPU time, and address space on Linux;
  - on Linux, a seccomp filter that denies network, process creation, file opening and file-system
    changes.
- **Crashes and hangs.** A worker that misses the 30 s job deadline is killed; one that crashes is
  replaced. The file is recorded as not parsed.
- **Parse budget.** Each parse has a 2 s budget through tree-sitter's progress callback. Tree walks are
  iterative and stop at depth 1,000.
- **Size limits.** Files above 16 MiB are never read (BP-07). Files above 1 MiB are parsed for their
  outline only.

## Commands

```
cerag outline FILE [--repo DIR]          symbols and imports of an indexed file
cerag explain file FILE [--repo DIR]     now also: language, tier, symbol and error counts
```

## Evidence

| Claim | Test |
|---|---|
| Golden suites: 10 Tier 1 languages plus TSX, 3 Tier 2 grammar languages, 3 pattern languages, 3 embedded hosts | `crates/cerag-parse/tests/golden.rs`. Every expectation was reviewed by hand; invariants check bounds, name ranges and nesting on every case. |
| All 23 packs load; capture names use the vocabulary; grammar versions match `Cargo.lock` | `tests/packs.rs` |
| Broken files yield symbols for their well-formed regions, in all 10 Tier 1 languages | `tests/robustness.rs` |
| Deterministic across runs and 8 threads | `tests/robustness.rs` |
| Deep nesting, 4 MiB lines, 20,000 definitions and garbage are bounded; the time budget stops a parse | `tests/robustness.rs` |
| A crashing or hanging worker costs one file; worker output equals in-process output; the Linux sandbox blocks files, network and process creation | `tests/isolation.rs` (the sandbox assertions run on Linux in CI) |
| Throughput | See below |
| End to end through `cerag index` with workers | `crates/cerag-cli/tests/index.rs` |

## Throughput

**Exit criterion (at least 20 MB/s per core): not met.** Measured per file on an Apple M1, one thread,
release build (`tests/throughput.rs`):

| Language | Raw parse MB/s | Full extraction MB/s |
|---|---|---|
| Java | 13.7 | 3.4 |
| Go | 12.6 | 3.3 |
| JavaScript | 12.6 | 2.9 |
| TypeScript | 11.8 | 2.8 |
| Rust | 11.8 | 2.9 |
| Python | 10.2 | 3.2 |
| C | 9.2 | 3.0 |
| C++ | 7.8 | 2.2 |
| Kotlin | 6.5 | 2.5 |
| C# | 6.4 | 2.5 |
| Pattern languages | - | 25 to 45 |

- **Raw parsing is already below the target.** Tree-sitter alone runs at 6 to 14 MB/s per core on this
  machine, so the target cannot be met by any extraction built on it. Full extraction costs about 3 to 4
  times the parse, mostly in running the tree-sitter queries.
- **A quadratic scope lookup was fixed.** It had made extraction 10 times slower.
- **Effective throughput on pushes is much higher.** Fact segments are content-addressed, so unchanged
  files are never re-parsed, and workers run one per core.
- **Next steps:** profile the queries and fuse them, and revisit the target with the plan owner.

## Known gaps

- SQL in strings and template languages (ING-025) are not extracted.
- Import specifiers are recorded as written. Resolving them to files is BP-09.
- Chunks (`chunks.scm`) arrive with chunking in BP-10.
- Syntax only, with no type information, until precise indexing (BP-46). Call targets are resolved within
  the file only.
- Fuzzing runs nightly for 60 s per target, not the plan's 24 hours per grammar.
