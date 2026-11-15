# Citations and grounding (BP-20)

Every location CERAG returns carries a citation (CTX-060). `validate` checks the citations in an answer
mechanically and decides when the answer may be called grounded (CTX-061 to CTX-065).

Code:
- `crates/cerag-context/src/cite.rs`: forms, parsing, extraction.
- `crates/cerag-context/src/grounding.rs`: blocks, claims, policy, quote check.
- `crates/cerag-tools/src/tools/validate.rs`: the resolver and the tool.
- `eval/src/cerag_eval/support.py`: the support judge harness.

```
cerag validate answer.md --class T2
some-agent | cerag validate --json
cerag call validate '{"text": "Retries are in src/net.rs:41-78@4f2a9c1.", "task_class": "T2"}'
```

## Forms (Section 6.7)

| Form | Example |
|---|---|
| Compact | `services/ledger/src/retry.rs:41-78@4f2a9c1`, `a.rs:7@4f2a9c1`, `README.md@4f2a9c1` (a whole file), `a.rs:7@worktree` |
| URI | `cerag://github.com/acme/payments@4f2a9c1e…/services/ledger/src/retry.rs#L41-L78` (path percent-encoded) |
| Structured | `{"repo", "commit", "path", "blob", "start_line", "end_line", "start_byte", "end_byte", "generation", "overlay"}` |

**Labels.** A commit label is 7 to 64 lowercase hexadecimal digits, or `worktree` for the working-tree
overlay.

**Implicit commits.** `path:41-78` without `@label` is accepted and checked against the scope's commit,
marked `implicit`, because models often drop the label. Without a label a line range is required, and
the path must look like a file, so `localhost:8080` and `12:30` are not citations.

**Extraction from an answer**, in this order:
1. JSON objects with `path` and `commit`, at any depth (a final answer object, for instance).
2. Backticked spans that are citations as a whole. Only these may hold paths with spaces or markers.
3. Bare tokens in prose, with trailing sentence punctuation dropped.

Each citation keeps its offset, so its line in the answer is reported.

## Validity (CTX-061)

**When a citation is valid:**
- its repository is one this server serves (the scope's when none is stated);
- its commit resolves in that repository;
- its path is a file (or, without a range, a directory) at that commit;
- its range lies within the file;
- its blob and byte range, when stated, match. The byte range must cover the stated lines.

**Two allowances:**
- A path that CERAG made display-safe (`bidi⟦U+202E⟧name.py`) is read back to the file it names.
- A citation into the working tree is checked against the overlay, or against the live scan when
  nothing is indexed.

| Status | Meaning |
|---|---|
| `valid` | Everything checks out |
| `unknown_repo` | Not a repository this server serves |
| `unknown_commit` | No commit starts with the label, or the prefix is ambiguous |
| `unknown_path` | No such path at that commit (or in the working tree) |
| `out_of_range` | The range ends after the file's last line |
| `blob_mismatch` | The stated blob is not the file's blob at that commit |
| `byte_mismatch` | The byte range is outside the file or covers other lines |
| `not_a_file` | The path is a submodule |
| `no_overlay` | A `worktree` citation in a scope with no overlay |

**Fields of a valid citation:**
- the full commit, the blob and the file's line count;
- `current`: whether the commit is the scope's;
- `uri`: the URI form. Every location is thereby expressible in all three forms.

**Uncommitted citations (CTX-065).** A citation into the overlay is labelled `uncommitted`. It never has
a URI or a commit, and it is rendered `path:a-b@worktree`, never as a commit citation.

## Grounding (CTX-062)

**Splitting the answer.** It is split into blocks: paragraphs, list items (one finding each), table
rows, headings and fenced code.
- **Claims.** A paragraph, item or row makes a repository claim when it names code: a citation, an
  inline code span, a file path, or an identifier written the way code writes it (`snake_case`,
  `CamelCase`, `a::b`, `name(`, `a.b(`).
- **Fenced code** is a quote. Its citations count for the block before it.

**The verdict.** For T2 to T5, the answer is grounded only when:
- it has at least one citation;
- every citation validates;
- every claim block has a citation.

T1 and T6 answers get the same checks without a verdict.

**What fails is listed, never repaired:**
- the summary's `reasons`;
- each invalid citation, with its status and message;
- each uncited claim, as an `uncited_claim` result. It carries the block's answer line and first 160
  characters, labelled `X`: the answer is the caller's text.

## Quote check (CTX-063)

**What counts as a quote:**
- **Fenced code** (not JSON) is attributed to the last citation of the block before it, or to the first
  citation inside it.
- **Inline spans** of at least 20 characters that look like code are attributed to the nearest
  citation in their block. Shorter spans are names.

**How it compares.** The quote is compared with the cited range of the file at the cited commit, with
whitespace collapsed. Each part must occur in the range, in order. The quote is cut into parts at:
- line-number gutters (`41  code`, `41 | code`);
- elision markers (`⋯ 18 lines elided: …`);
- `...` and `…`;
- CERAG's `⟦…⟧` markers (redactions, hidden characters).

**Outcomes:**
- **Match:** listed on the citation.
- **Mismatch:** listed on the citation and in the reasons.
- **No citation, or an invalid one:** counted as unchecked.

## Support check (CTX-064)

`python -m cerag_eval support` measures how well a judge model's verdicts agree with labelled claims.

**The calibration set** (`eval/sets/support-calibration.jsonl`) has 38 claims about this repository's
code: 17 supported and 21 unsupported. Each holds its citation and the cited text, so the set is
self-contained.
- Most excerpts carry two claims: one the code supports, and one that changes a constant, a rule or a
  behaviour.
- Four claims name the same things as the code, but state what it does not show.

**The judge.**
- Its prompt treats the claim and the code as data.
- It answers `{"supported": …}`.
- Its spending goes through the ledger and needs prices before any call.
- The verdict is a metric, not a gate (CTX-064).

**What is measured so far: the lexical baseline only.** The baseline judges a claim supported when 60%
of its distinctive tokens occur in the cited code. Against the implementer's labels it reaches 63.2%
accuracy, Cohen's kappa 0.23. Nothing else is measured:
- the judge model's agreement needs model runs, which are deferred under the cost cap;
- the set needs a second person's labels before agreement "with people" can be reported.

## Measurements (exit criterion: 100% of citations emitted by CERAG validate)

| Corpus | Calls | Citations | Valid |
|---|---|---|---|
| Fixture repository (tests; paths with spaces, hidden characters, a 3,000-line file) | 22 calls over every tool | 39 | 39 |
| This repository at 292bdc8 (20 calls: map, tree, searches, outlines, open, references, graph, tests, impact, history log, blame and diff, dependencies, three context packs including a `diff:` review) | 20 | 682 | 682 |
| Working-tree overlay (tests) | `search` in the overlay scope | `@worktree` citations | all, labelled uncommitted |

**What counts as emitted.** Each result's citation, the elision markers and near-duplicate lists in
context packs, and the omitted candidates. CERAG's own status items (`index@…`, `validate@…`) carry
pseudo-citations that name no file and are not counted.

## Evidence

| Claim | Test |
|---|---|
| The three forms parse; invalid citations say why; extraction skips look-alikes; forms round-trip; 20,000 random strings never panic | `cerag-context` `cite` unit tests; fuzz target `citation_extract` |
| Blocks, claims, the policy, credit for quoted code, quote matching with gutters and markers | `cerag-context` `grounding` unit tests |
| Every citation CERAG emits validates | `crates/cerag-tools/tests/citation_tools.rs` `every_citation_cerag_emits_validates` |
| Each failure has its own status; valid citations carry commit, blob, lines and URI | `each_failure_has_its_status` |
| Grounded and not grounded answers, with reasons, uncited claims and quote mismatches | `the_grounding_policy_lists_failures_and_quotes_are_checked` |
| Overlay citations are uncommitted and never commit citations | `citations_into_the_working_tree_are_uncommitted` |
| `validate` in the determinism, caps and injection suites | `contract.rs` |
| The support harness, verdict parsing, agreement and kappa, the budget guard | `eval/tests/test_support.py` |
