# The syntactic graph (BP-14, BP-16, BP-17)

The link step turns per-file facts into a graph: definitions, references, calls, instantiations, imports
and the type hierarchy. Every edge carries a precision tier. The graph is rebuilt incrementally for
every generation and every working-tree overlay. [ADR 0017](adr/0017-link-step.md) records the
design.

Code: `crates/cerag-link` (`summary`, `modules`, `symtab`, `resolve`, `tests`, `owners`, `table`,
`traverse`), `crates/cerag-catalog/src/graph.rs`, `crates/cerag-cli/src/graph_cmd.rs`. History, diffs
and co-change are in `crates/cerag-history` (below).

## Model

**Nodes** (GRA-004):
- **Files:** key `file <path>`.
- **Symbols in a package a manifest names** (npm, Cargo, Go modules, PyPI): a SCIP-style key, `cerag
  <manager> <package> <version> <path>/<qualified><suffix>`. The suffix is `#` for types, `().` for
  callables, `.` for other terms and `/` for namespaces.
- **Other symbols:** `local <path> <qualified>`.
- **Overloads** sharing a qualified name get `~2`, `~3`.

**Edges** (GRA-002 subset): `CONTAINS`, `DEFINES`, `IMPORTS`, `REFERENCES`, `CALLS`,
`INSTANTIATES`, `EXTENDS`, `IMPLEMENTS`, `OVERRIDES`, `TESTS` (BP-16, below) and `DOCUMENTS` (BP-17,
`docs/projects.md`). Each carries the following (GRA-003):
- source, destination and type;
- tier;
- evidence: file, byte range and line;
- the syntactic extractor recorded on the table or the pinned SCIP tool and version recorded for the evidence file;
- the generation, by the table it belongs to.

| Tier | When (GRA-010) |
|---|---|
| `resolved` | An import, a lexical scope, a module rule or a qualifier makes the target unique |
| `candidate` | Several targets; a name matched anywhere in the language family; a call that dynamic dispatch may send to an override; a member of a receiver whose type is unknown (at most 20 targets) |
| `exact` | A SCIP indexer resolved the committed occurrence or a language server answered for a dirty overlay |

The precise layer attaches to a committed generation after syntactic indexing. Queries hide weaker
edges at a matching exact occurrence by default. See [Precise graph and live navigation](precise-graph.md)
for local setup, limits and the explicit `show_hidden` option.

**Other outputs:**
- **Unresolved call sites:** name, qualifier and reason (`not found`, `unknown receiver`, `too many
  candidates`) (GRA-031).
- **Definition-use pairs** for locals and parameters (GRA-034).
- **Import cycles** between files (GRA-030).
- **Test index** and **ownership** (BP-16, below).
- **Project graph** (projects, dependencies, packages, build targets, visibility rules, configuration
  keys) and configuration-key uses by code (BP-17, `docs/projects.md`).
- **Importance** of every file and node, PageRank over resolved uses, and the weighted file graph
  (BP-18, `docs/ranking.md`).
- **Near-duplicate clusters** of files and definitions, from MinHash fingerprints made at parse time
  (ING-052, BP-19, `docs/context.md`).
- **A statistics summary** (the `graph-stats` index): edges by kind and tier and the unresolved rate,
  compared with the ref's previous generation at index time to raise regression alarms (GRA-083,
  BP-21, `docs/accuracy.md`).

The link step is version 5 (`LINK_VERSION`, which keys its caches) and the stored table is format 6
(`TABLE_VERSION`); facts are version 4 (SPDX licence, Markdown sections and
links, key-like string literals, near-duplicate fingerprints). A table from an older version does not decode; it reads
as no graph, and the tools ask for `cerag index` again.

## Tests (GRA-050, BP-16)

**Test files** are those the classifier marks as tests (BP-07), plus path conventions: `tests/`,
`src/test/`, `__tests__/`, `spec/`, `test_*.py`, `*_test.*`, `*_tests.*`, `*.test.*`, `*.spec.*`, and
`*Test`, `*Tests`, `*IT`, `Test*` for Java, Kotlin and C#.

**Test cases**, per framework, are found in each file's summary (cached with it):

| Framework | Cases |
|---|---|
| pytest, unittest | `test*` functions and methods; `unittest` when the file imports it |
| Go | `Test*`, `Benchmark*`, `Fuzz*`, `Example*` in `_test.go` files |
| Rust | functions with `#[test]`, `#[tokio::test]` or `#[rstest]` just before them |
| JUnit, TestNG, Kotlin | methods annotated `@Test`, `@ParameterizedTest`, `@RepeatedTest`, `@TestFactory` |
| xUnit, NUnit, MSTest | methods with `[Fact]`, `[Theory]`, `[Test]`, `[TestCase]`, `[TestMethod]`, `[DataTestMethod]` |
| GoogleTest, Catch2, Boost.Test | `TEST`, `TEST_F`, `TEST_P`, `TEST_CASE`, `SCENARIO`, `BOOST_AUTO_TEST_CASE` blocks (they parse as functions) |
| Jest, Vitest, Mocha | `it`, `test` and `describe` calls: the file is the test case |

Test classes are containers, not cases. A test file with no recognised case keeps its file node as the
case when its framework is known.

**`TESTS` edges** run from a test case (or test file) to non-test code, in a global pass after
resolution. The source of the evidence sets the tier and the rule:

| Rule | Tier | When |
|---|---|---|
| `test_call` | the use's tier (`resolved` or `candidate`) | the test case, or code inside it, calls, constructs or references the target |
| `test_import` | `candidate` | the test file imports the target |
| `test_naming` | `inferred` | the test file's name points at the target file (`test_store.py` and `store.py`, `StoreTest.java` and `Store.java`, `store.test.ts` and `store.ts`, preferring a mirrored tree), or a case's name points at a symbol of that file (`test_parse_config` and `parse_config`) |

One edge is kept per test and target, with the strongest tier. Test helpers (non-case functions in a
test file) are not tests, and nothing in a test file is a target.

## Ownership (ING-042, BP-16)

- **`CODEOWNERS`** is read from `.github/`, the root, `docs/` or `.gitlab/`, the first one found.
  Patterns follow `.gitignore` rules. The last rule matching the file or any of its directories wins.
  A pattern with no owners makes the path unowned. GitLab section headers are skipped.
- **`OWNERS`** files apply where no `CODEOWNERS` rule matches: the nearest one in the file's directory
  or above. Comment, `set`, `per-file` and `file:` lines are skipped.
- **Stored per generation** in the table: owner names, rules (file, line, pattern), and each file's
  rule. Ownership files are read like manifests but are left out of the manifest hash, so editing them
  does not re-resolve any file.

## History (GRA-062, GRA-063, ING-096, BP-16)

`crates/cerag-history` reads Git through `Repo::changes` (`git log --raw -M`, renames by similarity):

- **Syntax-level diff.** Symbols of two versions of a file are matched by qualified name and position.
  Each change is `added`, `removed`, `signature` (normalised), `body`, `formatting` (whitespace only),
  `renamed` (same kind and body without the name) or `moved` (removed from one file and added to
  another in the same commit). A container is compared without its members, and a container whose
  members were added or removed is not reported as reformatted.
- **Symbol history** follows the symbol across its renames, its file's renames and moves between
  files, and stops at the commit that added it.
- **Co-change** counts commits that changed each pair of files over a window, following renames to
  current names. Commits that change more than 50 files are left out. Support is the number of shared
  commits; confidence is support over the target's commits.

## Resolution

**Bare names** are resolved in order. A unique answer before the last step is `resolved`:
1. the local scope;
2. imported names;
3. the enclosing type's members, in Java, Kotlin, C# and C++;
4. the file's module-level names;
5. the same package (Go, Java, Kotlin), enclosing namespaces (C#) or included headers (C, C++);
6. wildcard imports;
7. every module-level symbol with that name in the language family, as `candidate`.

C is the exception: it has one global namespace for external functions, so a unique function definition
there is `resolved`.

**Members** (`q.name`) are resolved through the qualifier recorded in the facts (facts version 2):
- `self`, `this`, `Self`: the enclosing type and its supertypes, plus overriding methods in subtypes as
  `candidate`.
- `super`, `base`: the supertypes.
- A module or package: its module-level names.
- A type: its members.
- A namespace: its members. C++ and C# namespaces are open, so the same namespace in other visible files
  counts too.
- Anything else: every member of that name, as `candidate`.

Methods declared outside their type (Go receivers, Rust `impl` blocks, C++ out-of-class definitions)
count as members of the type their qualified name names.

**Module resolution** per language family:

| Family | Inputs |
|---|---|
| Python | package roots: the repository root, `src/`, and every directory with `pyproject.toml`, `setup.cfg` or `setup.py` (and its `src/`); relative imports; `__init__.py`; submodules imported by name |
| TypeScript, JavaScript | relative paths with extensions and `index` files; `tsconfig.json` and `jsconfig.json` (`baseUrl`, `paths`, comments allowed); workspace packages by `package.json` name with `exports`, `types`, `module` or `main`; re-exports followed one level |
| Go | the module path from `go.mod` plus the package directory; the rest of the package is in scope |
| Rust | crate roots from `Cargo.toml` (`[lib] path`, `src/lib.rs`, `src/main.rs`), the module tree (`a.rs`, `a/mod.rs`), `crate`, `self`, `super`, workspace crate names, `pub use` re-exports |
| Java, Kotlin | packages and fully qualified names, wildcard and static imports, the same package |
| C# | namespaces, `using`, `using` aliases, enclosing namespaces |
| C, C++ | the including directory, `-I` and `-isystem` from `compile_commands.json` (build-machine paths mapped onto the repository), otherwise a unique path-suffix match; included headers two levels deep |

**Type hierarchy.** A first pass resolves every type's declared supertypes from its header. `EXTENDS`
and `IMPLEMENTS` edges and member lookup through supertypes use the result. `OVERRIDES` links a method
to the nearest supertype member of the same name.

## Incremental linking

Linking runs as memoised queries with early cutoff (INC-011, INC-092):
1. **Summaries.** Each file has a summary: its symbols with interface and body hashes, its imports and
   its declared supertypes. Summaries are cached under the file's facts key.
2. **Recorded queries.** A file is resolved only through queries over the symbol table. Each query
   records a hash of its answer: keys and interface hashes.
3. **Reuse.** A cached result is reused while the file's facts are unchanged and every recorded query
   still gives the same answer.

A body-only edit therefore re-resolves only the edited file. An edit to an interface re-resolves the
files whose queries it changed.

**Caching.** The cache lives in the segment store. Each generation lists its cache segments in a
`graph-cache` index, so garbage collection keeps them.

**Overlays** relink through the same cache, so the working tree has its own graph.

## Traversal (GRA-036)

`crates/cerag-link/src/traverse.rs` provides:
- callers and callees to depth k;
- the reverse-reference closure, which impact analysis builds on;
- the type-hierarchy closure, up and down;
- the shortest path between two symbols;
- a neighbourhood summary.

Every operation takes a depth, a node count, a time limit and a minimum tier (GRA-011), and reports
when it was truncated. The `references`, `graph` and `dependencies` tools (BP-15), and `tests` and
`impact` (BP-16, `docs/tools.md`), are built on them. `cerag graph stats|show|path|unresolved|cycles` inspects the graph itself.

## Evidence

| Claim | Test |
|---|---|
| Accuracy on annotated multi-file fixtures for every Tier 1 language | `crates/cerag-link/tests/accuracy.rs`, fixtures in `crates/cerag-link/tests/fixtures/` |
| Hierarchy, overrides, dispatch candidates, unresolved call sites, def-use, import cycles, evidence on every edge | `crates/cerag-link/tests/graph.rs` |
| Traversal limits and truncation, tier filter, shortest path, neighbourhood | same |
| Deterministic; a second link of the same input re-resolves nothing | same |
| A body-only edit re-resolves only the edited file (seven languages), and incremental equals full | same: `a_body_only_edit_relinks_only_the_edited_file` |
| Incremental equals full after random edits (4 languages × 12 rounds) | same: `incremental_linking_equals_a_full_link_after_random_edits` |
| Module resolution per family (Python roots, tsconfig and workspaces, Go modules, Rust module tree, includes) | `crates/cerag-link/src/modules.rs` unit tests |
| Generations and overlays carry a graph; garbage collection keeps the link cache | `crates/cerag-catalog/tests/graph.rs` |
| Member qualifiers in facts, for every Tier 1 language | `crates/cerag-parse/tests/qualifiers.rs` |
| Test discovery per framework (precision and recall 1.000 on the fixture labels), the classifier flag, `TESTS` edges by call, import and naming, ownership in the table | `crates/cerag-link/tests/discovery.rs` |
| Test paths and subject names by convention; last-match `CODEOWNERS` rules, ownerless patterns, `OWNERS` fallback | `crates/cerag-link/src/tests.rs`, `owners.rs` unit tests |
| Syntax diff kinds; symbol history across symbol and file renames and moves; file history; co-change with renames and bulk commits | `crates/cerag-history/tests/history.rs` |
| Rename records with similarity and blobs from `git log --raw` | `crates/cerag-git/tests/history.rs` `changes_list_files_with_renames_and_blobs` |

## Accuracy

On the annotated fixtures (`cargo test -p cerag-link --test accuracy -- --nocapture`):

| Language | Sites | Resolved precision | Resolved recall | Candidate recall |
|---|---|---|---|---|
| Python | 12 | 1.000 (9/9) | 1.000 (9/9) | 1.000 (2/2) |
| TypeScript | 9 | 1.000 (8/8) | 1.000 (8/8) | 1.000 (1/1) |
| JavaScript | 9 | 1.000 (8/8) | 1.000 (8/8) | 1.000 (1/1) |
| Java | 10 | 1.000 (10/10) | 1.000 (10/10) | 1.000 (2/2) |
| Kotlin | 9 | 1.000 (7/7) | 1.000 (7/7) | 1.000 (2/2) |
| Go | 11 | 1.000 (7/7) | 1.000 (7/7) | 1.000 (3/3) |
| Rust | 12 | 1.000 (13/13) | 1.000 (13/13) | 1.000 (1/1) |
| C | 10 | 1.000 (9/9) | 1.000 (9/9) | — |
| C++ | 8 | 1.000 (10/10) | 1.000 (10/10) | 1.000 (2/2) |
| C# | 8 | 1.000 (10/10) | 1.000 (10/10) | 1.000 (1/1) |

**Read these as a regression floor, not an accuracy estimate.** The fixtures were written alongside the
resolver, they are small, and every gap they exposed was fixed. The first run before those fixes scored
0.50 to 0.875 resolved precision for six languages:
- **Java, C#, JavaScript:** the annotations missed correct edges, so correct edges counted as wrong.
- **Rust:** the annotations used the wrong separator.
- **Kotlin, Go, Rust, C, C++:** real gaps, fixed:
  - Kotlin member access;
  - Go receivers and package-qualified types;
  - Rust re-exports and module paths;
  - C prototypes inside include guards;
  - open C++ namespaces.

BP-21 measures accuracy on the pilot repositories, against labels written by someone other than the
resolver's author.

## Measurements

Release build on an Apple M1 (8 cores, 16 GB), on battery, with a load average of 6 to 8 and swap in
use: not an idle reference machine. The corpora are crates from the local cargo registry, so mostly
Rust, each committed as one repository.

| Corpus | Full index (link step) | Peak memory | Index size | Edges (resolved, candidate) | After a one-line edit |
|---|---|---|---|---|---|
| 1.14 million lines, 4,183 files (2,927 with facts) | 26.5 s (3.3 s) | 434 MB | 138 MB (2.4× of 56 MB) | 903,486 (310,324, 593,162) | 1 file re-resolved; link 0.96 s; index 3.8 s |
| 8.85 million lines, 14,726 files (10,600 with facts) | 157 s (54.7 s) | 1.08 GB | 576 MB (1.7× of 345 MB) | 4,857,024 (1,659,068, 3,197,956) | 1 file re-resolved; link 13.5 s; index 25.9 s, peak 1.32 GB |

On the 1.14-million-line corpus, 866,086 references and calls were considered:

| Outcome | References |
|---|---|
| Resolved to one target | 151,908 |
| Candidate sets | 209,239 |
| Locals and parameters (def-use) | 108,249 |
| External modules | 32,083 |
| Unresolved (mostly standard-library names, macros, and calls with more than 8 name matches) | 364,607 |

**Before two fixes.** A first run kept up to 20 candidates for name-only matches and held every file's
edges as key strings until the end. On the 8.85-million-line corpus that made 13.9 million edges (88%
candidates), 240 s and 2.76 GB peak memory, beyond NFR-004's 1.5 GB. Capping name-only candidates at 8
and turning each file's result into compact rows inside the workers gave the numbers above.

**After an edit.** Only the edited file is re-resolved, but every link still reads every summary,
re-checks every cached file's queries and rebuilds the table. That costs 0.96 s at 2,927 files and
13.5 s at 10,600, which is proportional to the repository, not to the change.

**With tests (BP-16)**, on the 4,183-file corpus: 320 test files, 1,771 test cases and 21,738 `TESTS`
edges (2.3% of all edges). A full link takes 3.2 s (3.3 s before) and the indexer peaks at 494 MB
(434 MB before). `cerag graph stats` prints the test counts.

## Known limits

- **Types through variables.** `x = Foo(); x.bar()` gives `bar` as a candidate set, not `Foo.bar`. Only
  qualifiers that name a module, type, namespace, `self` or `super` resolve.
- **Rust trait implementations.** `impl Trait for Type` does not produce `IMPLEMENTS` edges yet: the
  impl block is not a symbol in the facts, so its trait reference has no type to attach to.
- **Aliased names.** Per-name aliases in an import are only partly kept by the facts (TypeScript
  `B as C`, a Rust group `{X, Y as Z}`); unaliased names are complete.
- **Dynamic calls.** Reflection, dynamic imports and string-keyed dispatch are unresolved call sites
  with their name. Their string keys are not extracted yet.
- **Standard library.** Standard-library and third-party names are unresolved or external, not linked.
- **Tests.** Discovery is measured on fixtures written with the rules (BP-16's 0.95 precision target
  needs pilot repositories, D12). `TESTS` edges come from direct uses only: a test that reaches code
  through a helper or fixture links to the helper's targets only when the helper is inside the test
  case. Parameterised and generated tests are one case each. GoogleTest cases are all named `TEST`.
- **History** reads at most 300 commits per `diff` call and 2,000 for co-change, and parses old versions
  in the tool process with a 2-second limit, as the live scan does, not in the sandboxed parse workers.

## Runtime and service attachments (BP-47)

`cerag graph runtime` attaches CI line coverage to the current indexed commit.
Use `--test PATH#NAME` for a Python or Rust case, `--test PATH` for a Node test
file, or `--from OLD_REF` to carry unchanged lines forward from an ancestor
attachment. `COVERS` gives inferred test-to-file and test-to-symbol links for
reported line ranges. Python call reports carry tier `inferred` and evidence
kind `reported`. Runtime evidence coexists with syntactic and precise evidence.
Independent exact observation remains open. See [runtime evidence](runtime-evidence.md).

`cerag graph services` adds schema entities, framework registrations, service
and test-support links, and configuration evidence. Each attached rule carries
its extractor version. See [services](services.md).

`cerag graph infer` adds the inference layer: `FLOWS_TO` and `TAINTS` edges imported from
external analysers' SARIF, model-resolved calls at tier `inferred` (applied to a language only after
their precision against SCIP passes), and inferred taint flows for review. `cerag graph communities`
finds modules from resolved edges, and `cerag graph export` writes a bounded subgraph
(`cerag-subgraph/1`). See [graph inference](graph-inference.md).
