# Context packs (BP-19)

`context_pack` assembles the smallest set of evidence a model needs for a task, from one snapshot,
within a token budget, with a citation on every item (Section 12 of the requirements).

Code:
- `crates/cerag-context`: the assembler.
- `crates/cerag-tools/src/tools/context_pack.rs`: the tool, seeds, and the view as a source.
- `rules/context/expansion.yaml`: the rules and budget policy.
- `crates/cerag-facts/src/similarity.rs` and `crates/cerag-link/src/similar.rs`: near-duplicate
  fingerprints and clusters.

```
cerag context "how are retries configured?" --seed src/net.rs#retry --budget 16000 --family claude
cerag context --class T4 --seed diff:main --format tagged
cerag call context_pack '{"task": "...", "seeds": ["key:DATABASE_URL"], "task_class": "T5"}'
```

## Inputs (CTX-001)

| Argument | Meaning |
|---|---|
| `task` | What the context is for. Without seeds, it is searched (router v0) and the matches are the seeds |
| `task_class` | `T1` to `T6` (default `T2`) |
| `seeds` | Symbol ids (`path#Name`), paths, citations (`path:10-40@abc1234`), `key:NAME` for a configuration key, `diff:REV` for the definitions changed since `REV` |
| `focus` | Files the caller already has in view |
| `budget_tokens` | Hard cap, 500 to 64,000 (default 8,000) |
| `model_family` | `generic`, `claude`, `gpt` or `gemini`: the tokenizer the budget is measured in |
| `format` | `markdown` (default), `tagged` or `json` |
| `snapshot` | The token of the previous pack in the session |
| `context_window` | The model's window, for the effective-context ceiling |
| `manifest` | Also list every excluded candidate |

## Pipeline (CTX-002)

1. **Seed.**
   - The caller's seeds are used as given. For a `diff:REV` seed, the snapshot's blobs are compared
     with `REV`'s tree and each changed file is diffed by syntax (at most 60 files). Changed
     definitions are seeds, weighted by change: signature 1.0; body, rename or move 0.9; added 0.8. A
     file that changed without a definition change is a seed itself.
   - With no seeds, `search` on the task text gives up to eight, weighted by rank.
2. **Expand.**
   - The rules for the seed's kind (function, type, file, config, test, other), adjusted by the task
     class, follow graph relations from each seed (below).
   - Every symbol whose body may be shown adds its used symbols (calls, instantiations, references; at
     most eight, non-hub, most important first) at signature level.
   - Every member adds its enclosing type at signature level.
3. **Deduplicate.**
   - Overlapping or adjacent line ranges in one file are merged.
   - Exact duplicates share one candidate.
   - Near-duplicate clusters collapse to one representative, the others listed (below).
4. **Score.** Utility = relevance × rule priority × centrality.
   - Relevance is the seed's weight × 0.7 per step from the seed, × 0.3 for an item reached only
     through candidate edges.
   - Centrality is 1 + ln(1 + importance) / 4, with BP-18's importance.
5. **Fit** (below).
6. **Order and render** (below).
7. **Record.**
   - The pack id is a hash of the inputs, the generation, the rules and the tokenizer (CTX-051).
   - The snapshot token is signed.
   - The manifest covers every candidate.
   - The flight recorder keeps a `context.pack` decision record with the counts.

## Expansion rules (CTX-010 to CTX-015)

Rules are data: a versioned YAML file. Another file is evaluated with `cerag context --rules FILE`, or
with `CERAG_CONTEXT_RULES` for a server, without a release. Every pack records the rules' version and
hash. A step names a relation, a depth, the richest representation allowed, a per-seed maximum and a
priority:

| Relation | Follows |
|---|---|
| `ENCLOSED_BY`, `CONTAINS` | `CONTAINS`, both ways |
| `CALLS`, `CALLED_BY` | `CALLS` and `INSTANTIATES`; callers as call-site snippets |
| `REFERENCES`, `REFERENCED_BY` | `REFERENCES`; every use site |
| `SIGNATURE_TYPES` | References from the declaration's first lines to types |
| `SUPERTYPES`, `SUBTYPES` | `EXTENDS`, `IMPLEMENTS` |
| `OVERRIDES`, `OVERRIDDEN_BY` | `OVERRIDES` |
| `INSTANTIATED_BY` | Construction sites |
| `TESTED_BY`, `TESTS` | `TESTS`; a test file only when none of its cases is a target |
| `READS_CONFIG`, `READERS` | `CONFIGURES` to the key's definition, and back to the code that reads it |
| `DOCUMENTED_BY` | `DOCUMENTS` to the definition, then to its file: the documentation section |
| `IMPORTS`, `IMPORTED_BY` | File imports, as a list |
| `SIBLING_IMPL` | Other implementations of the same supertype (the convention to follow) |
| `OWNERS` | The `CODEOWNERS` or `OWNERS` line |

The task-class overrides follow CTX-011:
- **T1:** nothing beyond the enclosing unit.
- **T2:** callees to depth 2, and documentation.
- **T3:** callers to depth 3 and up to 50, references, subtypes, overriding methods, tests and owners.
- **T4:** callers, tests and owners of the changed code.
- **T5:** the call path upward to depth 3, and configuration.
- **T6:** callers and tests at shallow depth, a full test as a template, sibling implementations.

**Tiers and bounds (CTX-012, CTX-013):**
- Each use site keeps only its best tier.
- A site resolved only to candidates is followed when it has at most three targets, none of them a
  hub. A candidate callee must be a function, type or macro, and the item is labelled `candidate
  edge`.
- Symbols in the top 0.5% by inbound edges, with at least 25, are hubs. A hub is shown by signature
  only and is never expanded beyond the seed.
- A pack has at most 400 candidates, and rules go at most 3 steps deep.

## Near-duplicates (ING-052, CTX-020 to CTX-022)

**Fingerprints.** At parse time, every file and every function, method, type, macro or test of at
least 4 lines and 40 normalised tokens gets a MinHash fingerprint.
- Tokenisation drops comments and whitespace; each string literal is one token, and so is each number.
- The hash is over 5-shingles, with 128 hash functions, keeping the low byte of each minimum: 128
  bytes per fingerprint.
- A definition with at least 90% of its file's tokens stands for the file.

**Clusters.** The link step clusters fingerprints by locality-sensitive hashing over 32 bands of 4
bytes. A pair whose estimated Jaccard similarity, corrected for chance agreement of bytes, is at least
0.8 is joined. Files join only files, definitions join only definitions, and a definition never joins
an enclosing one.

**In a pack:**
- Candidates in one cluster collapse to one representative. It is chosen by preference: a seed; not
  generated; not vendored; not test; closest to the focus files; most referenced.
- The others are listed by citation ("similar code at N other locations").
- For T3, T4 and T6, every location of an included cluster is listed, because a correct change may need
  to update every copy.
- Generated and vendored code is shown by name only. The graph has no `GENERATED_FROM` edges yet, so
  generated code is not replaced by its source.

## Budget fitting (CTX-030 to CTX-036)

Each candidate has up to four representations (CTX-031):

| Level | Definition | File | Lines (use sites, configuration, docs) |
|---|---|---|---|
| `full` | The whole range | The whole file, up to 300 lines | The lines |
| `elided` | Nested blocks elided | Top-level bodies elided | — |
| `signature` | Signature and documentation | Outline (top-level symbols, members of top-level types) | The lines of the uses |
| `name` | Citation and name | Citation | Citation |

**Elision (CTX-034).** Elided regions are:
- the interiors of members (for a type);
- closures and blocks (for a function), found from scopes and from layout. A run of at least three
  lines indented deeper than the body's statements, directly after a line that opens a block, is one
  block.

The kept lines are the opening line and the closing line. A marker names the lines left out and the
citation that retrieves them (`⋯ 18 lines elided: path:41-58@abc1234`), so no unit is cut. Licence
headers are elided the same way (CTX-023).

**Selection (CTX-032).** Greedy by marginal utility per token, where a step adds a candidate at a level
or upgrades it. Level values: full 1.0, elided 0.75, signature 0.4, name 0.1.
1. Fill within the category reserves: seeds 45%, definitions 20%, callers and usages 12%, tests 10%,
   configuration and documentation 8%, history 5%.
2. Fill again with the reserves pooled, so unused reserve is redistributed.

The rule file holds the reserves, level values, decay and thresholds (CTX-036).

**Constraints (CTX-033).** A step's cost includes what it requires, each at signature level or richer:
- a member's enclosing type;
- a call site's callee;
- a test's subject.

An item whose range lies inside an item shown in full is covered by it and costs nothing. When an item
is shown with its body, its used symbols are added at signature level, most central first, budget
permitting.

**The hard cap (CTX-030).** The pack is rendered and measured with the target tokenizer. While it is
over budget, the least useful item per token is lowered a level, seeds last, and requirements are
enforced again. The reported `used_tokens` is the measure of the final text.

**Overflow (CTX-035).** Candidates left out are listed at the end, best first, as many as fit (at most
20). Each is also a labelled result (`kind: candidate`, with why it was left out) whose citation `open`
accepts.

## Tokenizers (CTX-040)

`Tokenizer` is a trait:
- A declared family uses that family's estimate (ASCII bytes per token: Claude 3.5, GPT and Gemini 4).
- With no family, the conservative estimator applies: 3 bytes per token and 10% on top.
- A library caller can pass any counting function, for example a provider's counting endpoint, through
  `cerag_tools::tools::context_pack_with`.

Exact tokenizers arrive with the model gateway (BP-29).

## Rendering (CTX-041 to CTX-043, CTX-077)

**Layout.** All formats carry the same items and citations:
1. A stable prefix: repository, commit and a legend. It changes only with the commit, so provider
   prompt caches can reuse it.
2. Files by relevance, items in line order within a file.
3. A volatile summary at the end: pack id, task class, rules, tokenizer, budget and use, counts, the
   snapshot token, session accounting, notes, and the omitted candidates. The header fields of CTX-043
   are in the summary rather than the prefix, so that the prefix stays stable.

**Formats.**
- **Markdown.** One `## path [trust]` heading per file. Each item has a citation heading (`### path:a-b@commit
  · kind name · reason · level`) and a fenced block with numbered lines. The fence is longer than any
  backtick run in the content.
- **Tagged text.** `<context>`, `<file>`, `<item cite=… kind=… reason=… level=…>`. Tags open only at the start
  of a line, and content lines always start with a line number, so content cannot close a tag.
- **JSON.** `{"context": …, "files": [{"path", "trust", "items": [{"cite", "lines": [[n, text]], "elided", …}]}],
  "summary": […]}`.

**Repository text** appears only on numbered content lines, `doc:` lines, citation headings and list
lines, never on `note:` lines. In the structured result, repository names appear only inside labelled
results (EVAL-041).

### Native citations (CTX-078, BP-56)

`native: "anthropic"` (CLI `--native anthropic`) also returns the pack as Anthropic `search_result` content
blocks in the header's `native` field, one block per item, with `source` set to the item's citation.

- **Splitting.** Items shown in full are split into text blocks of 8 lines. `native.lines` gives each block's
  first and last line.
- **Resolving.** `cerag_context::native::resolve` maps a `search_result_location` citation from the model's
  answer back to `path:start-end@commit` and checks that its `cited_text` occurs in the cited blocks.
- **Default.** The text pack is unchanged. The record is `docs/eval/bp56/citations.md`.

### Per-class reserves (CTX-076, BP-56)

`budget.reserves_by_class` in the rule file overrides category reserves for one task class:
`{T3: {tests: 0.20}}`.

- A category the entry leaves out keeps the global reserve.
- `cerag_context::tune` derives such entries from utilisation records.
- None are set by default, since no utilisation data exists yet (`docs/eval/bp56/budget-policy.md`).

## Snapshots and the session (CTX-003, CTX-004, CTX-070)

Every item comes from one generation, possibly an overlay, named in the scope.

**The snapshot token** (`s1-…`, keyed BLAKE3, about 250 characters) records:
- the generation and overlay;
- a digest of every blob used;
- a 6-byte path hash and 3-byte blob prefix for up to 64 files;
- the session's pack tokens and pack count.

**Passing it back** as `snapshot`:
- adds this pack to the session total;
- when the generation changed, lists the earlier files whose content changed (results with reason
  `changed since the earlier snapshot`). Files no longer in the graph are counted.

A token from another server key is ignored, with a note.

**The ceiling.** The summary reports the session total against the effective-context ceiling: the
smaller of half the window and 120,000 (CON-070). The window defaults per family: Claude 200,000,
Gemini 1,000,000, others 128,000. From 80% of the ceiling, the summary advises compacting to cited
state. Only packs are counted: other tools' results are not visible to the token.

**Knowing when not to retrieve (CTX-075).** Candidates in focus files are shown by name only. When
every candidate is in the focus files, the pack is near-empty and says so.

## Measurements

### Latency (exit criterion: p95 at most 2 s for 16,000-token packs)

Warm in-process engine, release build, 50 calls per case, Apple M1 at a load average of about 3.5
(`crates/cerag-tools/examples/latency.rs`, `context_pack` cases). Seeds are symbol ids and paths
taken from the repository. "Mean tokens" is the measured size of the pack. Single seeds rarely fill
16,000 tokens, so the 32-seed case measures packs that do.

| Corpus | Case | p50 ms | p95 ms | Mean tokens |
|---|---|---|---|---|
| 4,183 files (2,927 linked, 142,433 symbols) | one seed, T2 | 2.5 | 5.2 | 1,017 |
| | one seed, T3 | 2.7 | 5.8 | 1,402 |
| | 8 seeds, T3 | 16.1 | 61.4 | 8,011 |
| | 32 seeds, T3 | 44.8 | 90.0 | 15,874 |
| | a file, T6 | 2.1 | 5.1 | 1,788 |
| | task text only (router seeds) | 44.3 | 81.3 | 6,652 |
| 14,726 files (10,600 linked, 948,152 symbols) | one seed, T2 | 5.2 | 14.5 | 944 |
| | one seed, T3 | 5.4 | 10.8 | 1,358 |
| | 8 seeds, T3 | 24.8 | 45.3 | 7,316 |
| | 32 seeds, T3 | 65.4 | 94.2 | 15,903 |
| | a file, T6 | 4.5 | 9.1 | 1,812 |
| | task text only (router seeds) | 89.3 | 217.5 | 7,172 |

The objective is met with a wide margin, also for packs that fill the budget. With task text only,
`search` dominates. A class M repository (100,000 files) is not measured.

**Index cost of fingerprints.** The 14,726-file corpus indexes in 143 s, against 136 s to 163 s in
BP-18, at 1.69 GB peak memory. The 4,183-file corpus takes 30 s.

### Quality

Context recall and precision on T2 and T3 are measured in BP-21. They need labelled tasks and model
runs, which are deferred under the cost cap.

## Evidence

| Claim | Test |
|---|---|
| A function seed brings its callees, callers as call sites, enclosing type, tests and documentation | `crates/cerag-tools/tests/context_tools.rs` `a_function_seed_brings_its_callees_callers_tests_types_and_docs` |
| The measured pack never exceeds the budget, and the dependency constraints hold: 10 budgets × 4 estimators × 3 formats × 4 task classes | `the_budget_is_never_exceeded_and_constraints_always_hold` |
| The same for caller-supplied tokenizers | `caller_supplied_tokenizers_bound_the_pack_too` |
| Byte-identical packs over 1,000 repeats | `packs_are_byte_identical_over_a_thousand_repeats`, and `contract.rs` |
| Overflow listed with handles that `open` accepts; the manifest accounts for every candidate | `small_budgets_list_what_did_not_fit_with_handles` |
| Near-duplicates collapsed, and listed for T3 | `near_duplicates_are_collapsed_and_listed_for_change_tasks`, `crates/cerag-link/tests/similar.rs`, `cerag-facts` `similarity` unit tests |
| Snapshot tokens: session totals, forged tokens, changed files after a new commit; `diff:` seeds for review | `snapshot_tokens_carry_the_session_and_report_changes` |
| Formats carry the same items and are well formed | `formats_carry_the_same_items_and_are_well_formed` |
| Near-empty packs for focus files | `focus_files_that_hold_everything_give_a_near_empty_pack` |
| Router seeds; configuration keys and owners; rules as data; actionable errors | `the_router_seeds_a_task_without_seeds`, `configuration_keys_and_owners_are_seeds_and_items`, `rules_are_data_and_bad_seeds_are_actionable_errors` |
| Golden packs for four fixture tasks | `golden_packs_for_fixture_tasks`, `crates/cerag-tools/tests/golden/context/` |
| Repository text only in labelled places, in the pack and the envelope | `contract.rs` `repository_text_appears_only_inside_labelled_data_blocks` |
| Rule files are validated with actionable errors | `cerag-context` `rules` unit tests |

## Known limits

- **History items (CTX-014)** are not assembled yet; the 5% history reserve is redistributed.
- **Seeds:** API-operation seeds need an API graph, which does not exist yet.
- **Generated code** is not replaced by its source: there are no `GENERATED_FROM` edges. Vendored code
  is shown by name, not as a package reference.
- **Elision by layout** assumes conventionally indented code. On code with unusual layout, a block may
  stay unelided, but nothing is cut mid-line.
- **Utility weights, reserves and level values** are the specification's defaults. They have not been
  tuned on utilisation data (CTX-052, BP-34).
- **Compaction** to cited state (CTX-071) and subagent isolation (CTX-072) are M5 work.

## Compaction, memory notes and context files (BP-34)

- **Compaction to cited state (CTX-071).** `context_pack` with a `state` argument does not assemble. It takes what the session established, decisions, open questions and files touched, and returns them as a state pack:
  - **Rechecks:** every citation is rechecked now;
  - **Changed:** one whose file changed since it was read is flagged `changed`;
  - **Invalid:** one that no longer resolves is reported with its status;
  - **The snapshot:** with the session's last `snapshot` token, files of that pack whose content changed are listed too.

  Claims are the session's text, labelled `X`.
- **Memory notes (CTX-073, SEC-088;** `crates/cerag-tools/src/notes.rs`, `cerag notes`).
  - **Who writes:** authorised people (`CERAG_NOTE_AUTHORS`, or `$CERAG_HOME/notes/authors`), or the control plane from a verified outcome; nobody else.
  - **What is refused:** a note must cite code that resolves. A note repeating 40 or more characters of what it cites, carrying hidden characters, or addressing an agent ("ignore previous…") is refused.
  - **When it is served:** only after review by a second authorised person, and never once a cited file changes (it has expired).
  - **History:** every change is an event in an append-only log (`cerag notes log`).
  - **In packs:** active notes reach context packs, labelled `R1` with the class `memory-note`, only when the `memory_notes` layer is on.
- **Agent context files (ING-097, SEC-012, CTX-074;** `crates/cerag-tools/src/context_files.rs`, `cerag context-files`).
  - **Which files:** `AGENTS.md`, `CLAUDE.md`, `GEMINI.md`, `.cursorrules`, `.windsurfrules`, `.clinerules`, `.github/copilot-instructions.md`, `.cursor/rules/` and `.github/instructions/`.
  - **The inventory:** path, size, last author, and whether the ref is protected.
  - **When one loads:** only for change tasks (T6), as convention data labelled `R1`, when the policy in `$CERAG_HOME/context-files.json` allows it:
    - from a protected ref's generation, never from a working tree or the change being worked on;
    - on the allow-list;
    - within `max_bytes` (16 KiB by default);
    - without a Unicode hazard;
    - on a repository whose ablation passed.

    The default policy loads nothing.
