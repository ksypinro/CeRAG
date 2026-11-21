# The write profile (BP-42)

Five tools let an agent change code: `workspace`, `edit`, `run`, `check` and `propose`. Each edit either applies exactly or fails loudly. They form a separate profile that is never enabled implicitly (TOOL-022, CHG-058). The code is in the crate `cerag-write`.

```bash
cerag mcp --write [--profile full]             # the read tools plus the write profile, over MCP on stdio
cerag write TOOL '{"...": "..."}' [--repo DIR]  # one write tool from the shell
cerag write eval --out DIR                      # the edit-interface evaluation (EVAL-079)
```

## Tools

| Tool | What it does |
|---|---|
| `workspace` | `create` makes a Git worktree of the repository, detached at a pinned base commit, under `$CERAG_HOME/workspaces/<id>`, and returns the id. It also provides `list`, `status`, `diff` (everything that differs from the base, new files included, computed with a private index), `open` (lines with anchors), `snapshot`, `restore` (to the base or a snapshot) and `discard`. |
| `edit` | Edit operations, applied all together or not at all; or a structural `rename`. Then the repository's formatter runs on the changed files only. |
| `run` | A recipe action (`build`, `test`, `test_targeted`, `lint`, `format_check`, `typecheck`) or a command, in the sandbox with the network closed. Output is capped (the head and a longer tail), distilled, and labelled as untrusted data (CHG-039). |
| `check` | Chosen verification gates on the workspace diff. The default is the fast static set: G0, G1, G6, G7, G8, G9 and G11. Add G2, G4 and G5 for build and tests. Advisory only. |
| `propose` | Verifies the whole diff independently from fresh checkouts, with every gate, and signs an attestation over the patch and report. A passing change is queued under `$CERAG_HOME/proposals/<id>/` for the control plane's proposer (BP-45), which alone can open the draft pull request. The agent never holds a code-host token. |

## Edits (CHG-050 to CHG-052, CHG-090)

There is no fuzzy application anywhere.

- **`replace`.** `old` must occur exactly once. None, or several, is an error that says where and shows the region. An `old` that starts inside a line's indentation, replaced by indented text, is refused: it is the signature of a search string that lost its leading whitespace, which would otherwise apply with doubled indentation.
- **`diff`.** A unified diff. Every hunk's context and removed lines must equal the file at the stated line, byte for byte: no offset, no fuzz, no whitespace leniency.
- **`anchored` and `insert_after`.** Hash-anchored lines (TOOL-068). `workspace open`, and the read profile's `open` with `anchors: true`, show each line as `41#7kq|content`: the line number and three base-36 characters of BLAKE3 over the line's exact content. An edit names its anchors. It is refused outright if any anchored line changed since it was read, including a line that moved because something was inserted above it.
- **`create` and `delete`.** For whole files.
- **The batch.** A call's operations are checked first and written last. A mismatch anywhere writes nothing.
- **Syntax (CHG-051).** A file that parsed cleanly must still parse cleanly (tree-sitter: Python, Rust, JavaScript, Go and Java), or the edit is refused with the error's location.
- **Formatter (CHG-052).** The formatter is the repository's own: it is derived from the base recipe's format check, captured when the workspace is created, so a workspace's own edits cannot change it. Supported formatters are rustfmt, ruff, black, prettier and gofmt. It runs only on the files the edit changed. A reformatted file's anchors are stale, and the result says so.
- **Concurrency.** Edits to one workspace hold its lock (an OS file lock), so an anchor check and the write that follows it are atomic. When two writers read the same anchor, exactly one succeeds.

## Guards (CHG-054, CHG-055, CHG-036)

- **Paths** stay inside the workspace: relative, no `..`, nothing under `.git`, and nothing written through a symbolic link.
- **Generated files** are refused: a generated-code header in the first lines, or `linguist-generated` in `.gitattributes`. Edit the source and run the generator with `run`.
- **Vendored code** is refused: `vendor/`, `third_party/`, `node_modules/` and `linguist-vendored`.
- **Lockfiles** change only through package-manager commands run with `run`. Dependency installation itself needs the registry network, so it happens when the environment is built (two-phase, CHG-037), not through `run`.
- **Git** runs hardened, as everywhere in CERAG: no hooks, no filter or diff drivers, and no system or global configuration.

## Structural edits (CHG-091)

`edit` with `rename: {path, line, column, new_name}`:

- **Rust.** `rust-analyzer`'s rename over the Language Server Protocol, run offline, with build scripts, procedural macros and `cargo check` disabled and Cargo's compiler wrappers cleared, so no code from the repository runs. The real binary is resolved with `rustup which`, because the rustup proxy recurses for toolchains without the component.
- **Python, JavaScript, Go and Java, or Rust without rust-analyzer.** A syntax-tree rewrite of every identifier with the old name, in files of that language. Strings and comments are untouched. It is syntactic, so a different symbol with the same name is renamed too. The result lists every place changed, and `check` confirms the rename by building and testing (CHG-057).

The renamed texts pass through `edit`'s guards and syntax check like any other edit.

## Self-visibility (CHG-056)

After each `edit`, `run` and `restore`, the workspace's overlay is updated in the index, under the ref `worktree/<workspace>`. Read tools given `ref: "worktree/<workspace>"` see the agent's own edits.

## The edit-interface evaluation (EVAL-079)

`cerag write eval` runs 15 fixed edits in Python, Rust and JavaScript in each format. They include repeated text (where an exact match needs more context), indentation-sensitive blocks, insertions and deletions.

- **Scoring.** Each answer is parsed, applied with `edit` in a scratch directory, and scored:
  - `correct`;
  - `wrong`: applied, but the file differs from the expected result (an unsafe failure);
  - `rejected`: refused by the checks (a safe failure);
  - `unparsable`.
- **Format choice.** Each model's format is its best measured one (CHG-090): highest success, then fewest wrong applications.
- **Models.** BP-42 runs offline, with scripted models that reproduce the common failures:
  - `careful` is always right;
  - `drift` loses indentation in exact replacements and numbers diff hunks one line late;
  - `stale` anchors to a copy read before a line was inserted above.

  A live model plugs in through the same `Chat` interface. Measuring real models is deferred to BP-58.

Results are in `docs/eval/bp42/`.
