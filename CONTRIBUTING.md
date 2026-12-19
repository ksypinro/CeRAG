# Contributing to CeRAG

Thank you for your interest in CeRAG. Bug reports, documentation fixes, new language packs, tests and code are all welcome. This guide explains how to get set up and what a pull request needs before it can be merged.

By taking part you agree to follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## Contents

- [Ways to contribute](#ways-to-contribute)
- [Reporting bugs](#reporting-bugs)
- [Suggesting features](#suggesting-features)
- [Development setup](#development-setup)
- [Making a change](#making-a-change)
- [Pull request checklist](#pull-request-checklist)
- [Coding standards](#coding-standards)
- [Project conventions](#project-conventions)
- [Licensing of contributions](#licensing-of-contributions)

## Ways to contribute

- **Report a bug** or a wrong answer from a tool (see below).
- **Improve the documentation** in `docs/`, or fix a typo anywhere.
- **Add or improve a language.** A pattern-based language needs only a directory under `languages/` and tests; see [languages/README.md](languages/README.md) and [docs/parsing.md](docs/parsing.md).
- **Fix an issue.** Issues labelled `good first issue` or `help wanted` are a good place to start. Comment on the issue first so that work is not duplicated.
- **Review pull requests.** Careful reviews are as valuable as code.

For a large change (a new tool, a new crate, a change to the tool contract or to storage formats), please open an issue to agree on the design before writing code.

## Reporting bugs

Search the [existing issues](https://github.com/ksypinro/CeRAG/issues) first. If none matches, open a new one with the bug report template and include:

- the output of `cerag --version` and `cerag doctor --json`;
- your operating system and architecture;
- the exact command or tool call, what you expected and what happened;
- a minimal repository or file that reproduces it, if you can share one.

Remove secrets and private code from anything you paste. **Security vulnerabilities must not be reported in public issues**; follow [SECURITY.md](SECURITY.md) instead.

## Suggesting features

Open an issue with the feature request template. Describe the problem first, then the solution you have in mind, and any alternatives you considered. Requirement IDs from [requirement.md](requirement.md) (for example `RET-064`) are welcome where they apply.

## Development setup

| Tool | Version | Install |
|---|---|---|
| Rust | pinned in `rust-toolchain.toml` (1.99) | [rustup](https://rustup.rs); the pinned toolchain installs itself on first use |
| Python | 3.11 or newer | for the evaluation harness in `eval/` |
| cargo-deny | 0.20 or newer | `cargo install --locked cargo-deny` |
| git | 2.31 or newer | |

On macOS with Homebrew's rustup, put `/opt/homebrew/opt/rustup/bin` on your `PATH`.

```bash
git clone https://github.com/<you>/CeRAG.git
cd CeRAG
cargo build -p cerag-cli        # the `cerag` binary, in target/debug/
make check                      # format, clippy, tests, Python tests, dependency policy
```

Other targets:

```bash
make ci             # local CI: every job of .github/workflows
make ci-quick       # the fast jobs only (Rust, Python, supply chain)
make hooks          # once per clone: a pre-push hook that runs local CI
make reproducible   # build the cerag binary twice and compare
make bench          # benchmarks
```

Some local CI jobs need Docker images or the nightly toolchain; a job that cannot run is skipped and tells you the command that enables it.

## Making a change

1. **Fork** the repository and create a branch from `main` with a short descriptive name, for example `fix/search-directory-paths` or `feat/lua-imports`.
2. **Make focused commits.** One logical change per pull request is much easier to review than a mix.
3. **Write tests** for new behaviour and for every bug you fix (see [Test harnesses](#test-harnesses)).
4. **Run `make check`** and make sure it passes. Hosted CI is not used: the maintainers run the full local CI (`make ci`) before merging, so a pull request that fails it will be sent back.
5. **Open a pull request** against `main` using the template. Link the issue it closes (`Closes #123`).
6. **Respond to review.** Push follow-up commits to the same branch; the maintainers squash or rebase when merging.

### Commit messages

A short imperative subject line (about 50 characters, no trailing period), a blank line, then what changed and why:

```text
Accept plain directory paths in search

`search --path src` matched nothing because directory paths were
treated as globs. Treat a path without glob characters as a prefix.
```

## Pull request checklist

A change is ready to merge when:

1. `make check` passes, and the maintainers' `make ci` run passes.
2. New behaviour has unit, golden, contract or determinism tests, as relevant.
3. Determinism and token-budget invariants still hold.
4. New operations emit telemetry spans, metrics, cost events and decision records, and they appear in the run bundle ([docs/recorder.md](docs/recorder.md)).
5. Paths that produce content use the redaction and trust-labelling functions.
6. New tools, configuration keys and procedures are documented in `docs/`.
7. Changes to retrieval or agent behaviour show no regression on the offline evaluation and on the replay of stored run bundles.
8. Tests make no paid model calls and use no paid service.
9. A code owner of each touched area has approved it ([.github/CODEOWNERS](.github/CODEOWNERS)).

## Coding standards

- **Formatting:** `cargo fmt` with the repository's `rustfmt.toml`.
- **Lints:** `cargo clippy --workspace --all-targets --all-features -- -D warnings` must be clean. The workspace forbids `unsafe` code and warns on missing documentation.
- **Errors:** return errors instead of panicking in library code; `unwrap` and `expect` belong in tests.
- **Dependencies:** add a new dependency only when it is clearly worth it, declare it in `[workspace.dependencies]`, and make sure it passes `cargo deny check`. Only permissive licences are allowed (see [deny.toml](deny.toml)); copyleft dependencies (GPL, AGPL, LGPL) are refused, and each new MPL-2.0 dependency needs a note in the pull request.
- **Python** (in `eval/`): standard library first; locked dependencies with hashes.

## Project conventions

### Test harnesses

- **Determinism.** Use `cerag_testkit::assert_deterministic(name, || output_bytes)` for anything whose output is stored, hashed or returned to agents. It runs the function 20 times in sequence and from 1 and 8 concurrent threads.
- **Golden tests.** Put cases under a suite directory as `<case>/input/...` and `<case>/expected.json`, and call `cerag_testkit::run_golden`. Regenerate expectations with `UPDATE_GOLDEN=1 cargo test` and review the diff: code owners must approve any change to expectation files.
- **Fuzzing.** Add a target under `fuzz/fuzz_targets/` for every new parser, decoder or protocol layer.
- **Benchmarks.** Use criterion in a `benches/` directory with `harness = false`.

### Telemetry

Create spans only through `cerag_telemetry::spans` and emit events through `cerag_telemetry::emit`, so span names and attribute keys follow [docs/telemetry.md](docs/telemetry.md). Never put content (source, file text, prompts, answers, diffs, secrets) in a `tracing` field or format string: the redaction lint (`crates/cerag-telemetry/tests/redaction_lint.rs`) fails the build. Record billable usage with `CostMeter::record_cost` and an `Attribution`.

Run the CLI with `CERAG_LOG=text` or `CERAG_LOG=json` to see logs on standard error.

### Feature flags

Every experimental capability and every new retrieval layer ships behind a flag declared in `crates/cerag-core/src/flags.rs`. A flag has a dotted name, an owner, a default (off for experimental work), a scope, and whether it changes index contents. `cerag flags list` prints the registry. Remove a flag only after its feature has passed its evaluation gate and run for one release.

### Security-sensitive code

The threat model is [docs/security/threat-model.md](docs/security/threat-model.md). Every control is registered in [docs/security/controls.yaml](docs/security/controls.yaml) and checked by `crates/cerag-core/tests/control_registry.rs`. Changes to `cerag-sandbox`, `cerag-policy`, `cerag-authz` or the workflows get extra review.

All repository and artefact content is untrusted data. Carry it as `cerag_core::trust::Labeled` values so its trust class and provenance are never lost.

### Design decisions

Record technology choices and significant design decisions as architecture decision records in [docs/adr/](docs/adr/), starting from `0000-template.md`.

### Local CI jobs

`scripts/ci-local.sh` runs the jobs of `.github/workflows/ci.yml` and `fuzz.yml` on your machine:

| Job | What it runs |
|---|---|
| `rust` | `fmt --check`, `clippy -D warnings` and `cargo test --workspace` |
| `python` | the eval package's tests |
| `supply-chain` | `cargo deny` |
| `postgres` | conformance over TLS and the point-in-time recovery drill, on the compose stack |
| `nats` | the event bus |
| `eval-containers` | the T6 container path |
| `reproducible` | two release builds, compared |
| `install-smoke` | an offline install, then a first search |
| `fuzz` | each fuzz target for 60 seconds |

Logs are in `target/ci-local/<commit>/`. A commit that passes on a clean tree is marked in `.git/ci-local/`; the pre-push hook lets marked commits through and runs local CI for unmarked ones.

## Licensing of contributions

CeRAG is licensed under the [MIT License](LICENSE). By submitting a contribution, you agree that it is your own work (or that you have the right to submit it) and that it is licensed under the same MIT License, without any additional terms or conditions.

## Questions

Open a [discussion or issue](https://github.com/ksypinro/CeRAG/issues) if something in this guide is unclear; improving it is a contribution too.
