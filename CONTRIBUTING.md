# Contributing to CeRAG

## Setup

| Tool | Version | Install |
|---|---|---|
| Rust | pinned in `rust-toolchain.toml` | `brew install rustup` (macOS) or rustup.rs; the pinned toolchain installs itself on first use |
| Python | 3.11 or newer | system or Homebrew |
| cargo-deny | 0.20 or newer | `brew install cargo-deny` or `cargo install --locked cargo-deny` |

On macOS with Homebrew's rustup, put `/opt/homebrew/opt/rustup/bin` on your `PATH`.

```bash
make check          # format, lint, tests, Python tests, dependency policy
make ci             # local CI: every job of .github/workflows (hosted CI is disabled)
make hooks          # once per clone: the pre-push hook that runs local CI
make reproducible   # build the cerag binary twice and compare
make bench          # benchmarks
```

## Workflow

Each build phase in `implementation-plan.md` is one branch and one pull request.

1. Branch from `main`: `phase/bp-NN-short-name`.
2. Implement until the phase's exit criteria are met.
3. Run `make ci`, then push and open a pull request using the template. Hosted CI is disabled (the
   project pays for no hosted CI, decided 2026-11-19), so local CI is the check: the pre-push hook
   refuses a commit that has not passed it, and the pull request should say it passed.
4. Merge into `main`, then update your local `main`.

Commit messages: a short imperative subject line, a blank line, then what and why.

## Definition of done

A change is done when (implementation plan, Section 5.8):

1. It is reviewed by an owner of each touched crate (`.github/CODEOWNERS`).
2. Unit, golden and contract tests are in local CI (`make ci`) and passing.
3. Determinism and budget invariants still hold.
4. New operations emit telemetry spans, metrics, cost events and decision records, and they appear in
   the run bundle (from BP-05 and BP-57; `docs/recorder.md`).
5. Content-producing paths use the redaction and trust-labelling functions (from BP-03 and BP-07).
6. New tools, configuration keys and procedures are documented.
7. Changes to retrieval or agent behaviour show no regression on the offline evaluation and on the replay
   of stored run bundles (from BP-04 and BP-57).
8. The change spent nothing: no paid model call and no paid service (implementation plan Section 1.5).

## Test harnesses

- **Determinism.** Use `cerag_testkit::assert_deterministic(name, || output_bytes)` for anything whose
  output is stored, hashed or returned to agents. It runs the function 20 times in sequence and from 1
  and 8 concurrent threads.
- **Golden tests.** Put cases under a suite directory as `<case>/input/...` and `<case>/expected.json`,
  and call `cerag_testkit::run_golden`. Regenerate expectations with `UPDATE_GOLDEN=1 cargo test`, and
  review the diff: code owners must approve any change to expectation files.
- **Fuzzing.** Add a target under `fuzz/fuzz_targets/` for every new parser, decoder or protocol layer.
  The nightly fuzz workflow runs all targets.
- **Benchmarks.** Use criterion in a `benches/` directory with `harness = false`.

## Telemetry

Create spans only through `cerag_telemetry::spans` and emit events through `cerag_telemetry::emit`, so span names and attribute keys follow `docs/telemetry.md`. Never put content (source, file text, prompts, answers, diffs, secrets) in a `tracing` field or format string: the redaction lint (`crates/cerag-telemetry/tests/redaction_lint.rs`) fails the build. Record billable usage with `CostMeter::record_cost` and an `Attribution`.

Run the CLI with `CERAG_LOG=text` or `CERAG_LOG=json` to see logs on standard error.

## Feature flags

Every frontier capability and every new retrieval layer ships behind a flag declared in
`crates/cerag-core/src/flags.rs`. A flag has a dotted name, an owning phase, a default (off for
frontier work), a scope, and whether it changes index contents. `cerag flags list` prints the registry.
Remove a flag only after its feature has passed its gate and run for one release train.

## Dependencies

`deny.toml` sets the dependency policy: permissive licences only, no unknown registries or Git
sources, and an explicit ban list. Python dependencies, once added, are locked with hashes.

## Security

The threat model is `docs/security/threat-model.md`; every control is registered in `docs/security/controls.yaml` and checked by `crates/cerag-core/tests/control_registry.rs`. When a phase exits, run `docs/security/phase-exit-checklist.md` and add the phase to `docs/phase-status.yaml`: from then on, every control that phase owns must be implemented and name a test.

All repository and artefact content is untrusted data. Carry it as `cerag_core::trust::Labeled` values so its trust class and provenance are never lost.

## Decisions

Record technology choices and open decisions as architecture decision records in `docs/adr/`.

## Local CI

`scripts/ci-local.sh` runs the jobs of `.github/workflows/ci.yml` and `fuzz.yml` on this machine:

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

**Skips.** A job that needs something not on the machine is skipped with the command that enables it. Nothing is downloaded. These need downloads:
- the `nats:2.11-alpine` image;
- the `python:3.12-slim` image;
- the nightly toolchain with `cargo-fuzz`.

**Logs** are in `target/ci-local/<commit>/`.

**The pass mark.** A commit that passes on a clean tree is marked in `.git/ci-local/`. The pre-push hook lets marked commits through, and runs local CI for an unmarked commit before pushing it.
