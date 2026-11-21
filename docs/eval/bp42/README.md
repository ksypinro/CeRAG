# BP-42 evidence: the write profile and the edit-interface evaluation

Measured on 2026-11-21 on macOS arm64. As decided for this phase, nothing was spent on models: per-model edit success is deferred to BP-58.

## Edit-interface evaluation (EVAL-079)

`cerag write eval --out docs/eval/bp42` runs 15 fixed edits in three formats, with scripted models that reproduce the common edit-format failures. The results are in `edit-eval.md` and `edit-eval.json`, with every attempt.

| Model | Exact | Diff | Anchored |
|---|---|---|---|
| scripted: careful (always right) | 15/15 | 15/15 | 15/15 |
| scripted: drift (loses indentation; hunks one line late) | 7/15, 8 rejected | 0/15, 15 rejected | 15/15 |
| scripted: stale (anchors read before a line was inserted above) | 15/15 | 15/15 | 1/15, 14 rejected |

- **No row has a wrong application.** Every failure is a refusal that names the problem and shows the current region.
- **Indentation drift.** Before BP-42's indentation check, the `drift` model's exact replacements produced 5 wrong files: a search string that lost its indentation still matched as a substring, and the indented replacement doubled the indentation. The check now refuses them (`edit.rs`, with a test).
- **The one anchored success for `stale`** is an insertion at the top (`0`), which names no line, so staleness cannot affect it.
- **These are scripted models.** They show that the evaluation tells formats and failure modes apart, not how any real model performs. The exit criterion (edit success measured for every supported model) is open until BP-58.

## Tests

`cargo test -p cerag-write` runs 14 tests.

**Concurrent modification.** Two threads read the same anchor and race to replace that line, for 12 rounds. Exactly one write lands each round, and the other is refused as `stale_anchor`.

**Edits:**
- an anchor broken by another writer's change is refused, and nothing is written;
- an exact match must be unique, and a missing one shows where its first line is;
- a diff one line off, or with whitespace drift, is refused rather than shifted;
- a batch with one failing operation writes nothing;
- a syntax error in a clean file is refused.

**Guards:** generated files, lockfiles (`Cargo.lock`, `poetry.lock`), vendored code, `..`, `.git` and symbolic links are all refused, through the tool too.

**Workspaces:** create, edit, status, snapshot, diff, restore to a snapshot and to the base, and discard. The repository's own working tree and index stay untouched.

**`run`, `check` and `propose`:**
- a broken change fails its tests, `check`'s G4 fails, and `propose` does not queue it;
- a real fix with its test passes independent verification and is queued;
- its attestation verifies against the patch;
- no `cerag/` ref is created: nothing is pushed.

**Formatter:** rustfmt runs on the changed file only. An untouched, oddly formatted file stays as it was.

**Renames:**
- a syntax-tree rename across two Python files leaves strings and comments alone;
- `rust-analyzer` renames a Rust function and its use in another module, with build scripts and procedural macros disabled.

**Self-visibility.** Checked by hand with the binary and a scratch `CERAG_HOME`: an edit's marker is not found at `HEAD`, and `search --ref worktree/<workspace>` finds it in the overlay.
