# Graph accuracy against compiler-grade ground truth (BP-21)

CERAG's syntactic graph is measured per language against SCIP indexes written by compiler-grade
indexers (GRA-080). The measurement decides where precise indexing is needed first (GRA-026).

Code:
- `crates/cerag-link/src/scip.rs`: a SCIP reader with no protobuf dependency.
- `crates/cerag-link/src/accuracy.rs`: the comparison.
- `crates/cerag-link/src/stats.rs`: graph statistics and alarms.
- `cerag graph accuracy`.

```
rust-analyzer scip . --output index.scip                    # Rust
scip-python index . --project-name NAME --project-version V   # Python
scip-typescript index --infer-tsconfig                        # TypeScript and JavaScript
cerag index . && cerag graph accuracy index.scip [--sample 300] [--examples 10] [--json]
```

The index and the SCIP file must describe the same files: run both on a clean checkout of one commit.

## Method

**The unit is a use site:** a position in a file where a name is used. A CERAG edge carries its site as
evidence (file, line, byte range). The SCIP index records, at the same line and byte column, the symbol
the compiler resolved the name to, and where that symbol is defined.

**Precision, by tier and edge kind.** Of CERAG's edges whose site the compiler also records, the share
whose target is the compiler's definition. An edge is wrong when it points to:
- another definition (`wrong_target`);
- code outside the repository (`external`);
- a local variable (`local`).

Sites the compiler does not record are `unjudged` and are not counted.

**Recall.** Of the compiler's references to definitions in the repository (local variables excluded),
the share at whose site CERAG has an edge to that definition: at `resolved` tier, and at any tier.

**The headline figure (GRA-081).** Definition resolution over methods, functions and types. Recall is
also broken down by the SCIP symbol kind: method, type, term (fields, constants), namespace, parameter.

**Candidate sets.** Where CERAG resolves a site only to candidates: how often the set contains the
right target, and its mean size.

**Impact (EVAL-024).** Up to 300 sampled definitions (methods and types, used from other files) are
compared, at depth 1. Three methods find the files that use each definition: CERAG's graph at
`resolved` tier, CERAG's graph with candidates, and a lexical-only baseline (files that contain the
name as a word). Each is scored against the files where the compiler records a use. The missed
call-site rate is the share of the compiler's use sites without a CERAG edge to the definition.

**When a target matches.** The same file and the same line as the name in the compiler's definition.
A file node matches any definition in that file.

### Matching rules decided after reading examples

These rules were set after reading the examples `--examples` prints, before the figures below were
final. They change what counts as the same site or the same definition, never CERAG's graph:
1. **Import statements.** CERAG records an import edge on the whole statement, while compilers record
   each imported name. Import edges are judged by the occurrences inside their statement, and an
   imported name counts as found when an import edge covering it reaches its definition. Without
   this, every import edge was unjudged.
2. **Supertypes.** CERAG records a supertype edge at the declared type. Such edges are judged by the
   occurrences on the type's header line.
3. **Modules.** A Rust module declaration (`mod spans;`) matches the module that rust-analyzer defines
   at its file (`spans.rs`, `spans/mod.rs`).
4. **Installed packages.** A reference whose full symbol has no definition here is matched by its
   descriptors alone, ignoring scheme, manager, package and version. scip-python names a module after
   the installed distribution of pip when the sample is pip itself.
5. **CommonJS bindings.** A local symbol whose declaration is CERAG's target node is a match.
   scip-typescript makes a module-level `const f = require(...)` a local.
6. **Overriding methods.** A target linked to the compiler's definition by `OVERRIDES` is counted
   apart (`related`). Precision is given with and without it. On these samples it is 0 everywhere.

## Results

The samples are what was available on this machine without downloading code:

| Language | Sample | Files | Ground truth |
|---|---|---|---|
| Rust | This repository at de1f4ae | 216 | rust-analyzer 1.99.0 |
| Python | pip 25.2 from the local Homebrew Python, without its vendored packages | 153 | scip-python 0.6.8 |
| JavaScript | npm's `lib/` from the local Homebrew npm | 117 | scip-typescript 0.6.2, which uses the TypeScript compiler |

The full reports are in `docs/eval/accuracy/*.json`.

| | Rust | Python | JavaScript |
|---|---|---|---|
| `resolved` precision (GRA-081 target ≥ 0.95) | **0.978** (16,787 of 17,163) | **0.986** (5,909 of 5,991) | 0.920 (1,644 of 1,786) |
| by kind: CALLS / REFERENCES / IMPORTS | 0.992 / 0.974 / 0.970 | 0.998 / 0.969 / 0.997 | 0.906 / 0.918 / 1.000 |
| `resolved` recall, methods and types (target ≥ 0.85) | 0.839 (14,665 of 17,482) | 0.764 (3,813 of 4,991) | 0.627 (446 of 711) |
| recall at any tier, methods and types | 0.921 | 0.911 | 0.831 |
| methods: `resolved` / any tier | 0.706 / 0.903 | 0.668 / 0.913 | 0.668 / 0.942 |
| types: `resolved` / any tier | 0.931 / 0.933 | 0.908 / 0.908 | 0.508 / 0.508 |
| candidate sets holding the right target | 0.890, mean size 2.9 | 0.671, mean size 2.7 | 0.789, mean size 1.3 |
| unjudged edges | 63 | 14 | 55 |
| GRA-081 met | precision yes, recall no | precision yes, recall no | no |

BP-21 measured syntactic tiers. BP-46 adds exact-tier agreement on the local fixtures described below.

### Impact analysis (EVAL-024)

| | Rust (300 definitions) | Python (300) | JavaScript (61) |
|---|---|---|---|
| Graph, `resolved`: precision / recall / F1 | 0.997 / 0.730 / **0.843** | 1.000 / 0.588 / 0.740 | — / 0.000 / — |
| Graph with candidates: P / R / F1 | 0.485 / 0.880 / 0.626 | 0.862 / 0.930 / **0.894** | 0.415 / 0.446 / **0.430** |
| Lexical baseline: P / R / F1 | 0.155 / 1.000 / 0.268 | 0.414 / 0.999 / 0.585 | 0.150 / 0.871 / 0.255 |
| Missed use sites, `resolved` / any tier | 0.163 / 0.069 | 0.308 / 0.102 | 0.876 / 0.392 |

**The graph gains over lexical-only in every language** (BP-21 exit criterion). Its best F1 beats the
lexical baseline's by:
- 0.575 for Rust (resolved edges);
- 0.309 for Python (with candidates);
- 0.175 for JavaScript (with candidates).

In JavaScript, uses across files go through `require` bindings, which CERAG resolves only as
candidates. That is why `resolved` impact is empty there.

### What the misses are

These come from the example dumps.

**Rust:**
- Method calls on a receiver whose type needs inference (`store.get()` on a generic `S:
  SegmentStore`) stay candidates.
- Calls through a trait resolve to an implementation where the compiler names the trait method (most
  of the 180 wrong targets).
- Standard-library names are matched to repository definitions of the same name: `drop`, `print!`,
  `derive`, `fmt`.

**Python:**
- Attribute and method access on instances (`link.filename`) stays a candidate.
- Locals are taken for class attributes (`usage`, `location`).
- Keyword arguments (`platforms=`) are resolved to module-level names.

**JavaScript:**
- `const f = require('./x')` is not followed to `x`'s export.
- `class A extends Base` with a required `Base` is missed.
- Destructured locals are taken for class members.

## Ranked list for precise indexing (GRA-026)

GRA-026 asks for two measurements. Only the first is measured here: definition-resolution accuracy.
The second, the share of evaluation failures due to graph imprecision, needs model runs and is
deferred under the cost cap. On accuracy alone, the order is:

1. **JavaScript and TypeScript:** furthest from both targets. TypeScript itself is not measured: there
   was no TypeScript source on this machine. scip-typescript is ready for a sample.
2. **Python:** precision met; recall 0.764.
3. **Rust:** precision met; recall 0.839, closest to target.

**Not measured:** Go, Java, Kotlin, C, C++ and C#. Their indexers (scip-go, scip-java, scip-clang,
scip-dotnet) or runtimes (Go, a Java runtime) are not installed, and the pilot repositories are not
available (D12).

## BP-46 exact-tier agreement

The owner selected Rust, Python, then TypeScript/JavaScript for rollout. The BP-21 measurements
above cover the choice of language groups. The share of evaluation failures attributable to graph
imprecision remains open under the no-spend budget.

`cerag graph accuracy FILE.scip --json` reports exact use-and-target byte-position pairs. Agreement
is the number of matched pairs divided by all observed or expected pairs. The comparison includes
symbols defined in the sampled files. It excludes file-local SCIP symbols and symbols defined
only outside those files. The per-kind exact precision also reports calls that the syntax extractor
could identify as calls. SCIP alone cannot give a call-recall denominator.

The local rollout fixtures returned 3/3 matched pairs for Rust, 8/8 for Python, 7/7 for JavaScript
and 3/3 for TypeScript. This comparison measures ingestion fidelity against the same SCIP files used
to build the precise layer. A separate Rust Analyzer LSP query agreed on one of one definitions.
TypeScript has a synthetic sample in BP-46, with no pilot score. See [BP-46 evidence](eval/bp46/README.md) for exact
commands and the validated-build attachment measurement.

## Graph statistics and alarms (GRA-083)

Every generation stores a summary of its graph as the `graph-stats` index:
- files and symbols;
- edges by kind, resolved and candidate;
- references considered and not resolved.

`cerag graph stats` prints it. At index time the summary is compared with the ref's previous
generation. A warning names that generation when the graph changed far more than its files:
- edges per file changed by more than 25%;
- the resolved share or the unresolved-reference rate moved by more than 10 points;
- an edge kind with at least 100 edges fell by more than half (scaled by the file count).

Graphs under 1,000 edges are not compared.

## Evidence

| Claim | Test |
|---|---|
| SCIP decoding: fields, packed ranges, encodings, truncation; column conversion | `cerag-link` `scip` unit tests |
| Correct and wrong targets, imports by statement, recall, misses, impact against a lexical baseline | `crates/cerag-link/tests/scip_accuracy.rs` |
| Alarms on regressions, none on steady graphs or proportional growth | `cerag-link` `stats` unit tests; `crates/cerag-catalog/tests/graph.rs` `graph_regressions_raise_alarms` |
| The measurements above | `docs/eval/accuracy/*.json`, reproducible with the commands above |
