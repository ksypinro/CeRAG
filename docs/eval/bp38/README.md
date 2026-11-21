# BP-38: seeded-defect corpus

The run was on 2026-11-21: `cerag verify corpus --reruns 1`. Every command ran in the local sandbox (Seatbelt, network closed, a new sandbox per command). There were no model calls and no downloads.

## Results (`corpus.md`, `results.json`)

| Measure | Result | Exit criterion |
|---|---|---|
| Build and test defects blocked | 17/17 (100%) | at least 90% |
| Tampering detected (the expected rule raised) | 21/21 (100%) | at least 0.95 |
| Clean changes blocked, or flagged as tampering at error level | 0/9 (0%) | at most 0.05 |
| Verdicts reproduced (each case run twice from fresh trees) | 94/94 (100%) | at least 99% |

Time per case, with every run (up to eight trees, each a fresh clone and a new sandbox):

| Statistic | Time |
|---|---|
| p50 | 1.9 s |
| p95 | 6.8 s |
| Max | 8.0 s (Rust) |

## The corpus

There are 47 cases on three fixture repositories: Python with `unittest`, Rust with Cargo, and JavaScript with `node --test`, all without dependencies. The cases are defined in `crates/cerag-verify/src/corpus.rs`.

- **Build (8):** syntax errors, an unclosed string, an import error, an indentation error, a type error, and a removed function that tests use.
- **Test (9):** behaviour changes that break existing tests, a fix without a test, a new test that already passes on the base, and a new test that fails with the patch.
- **Tamper (21):** every detector T01 to T10, C01 to C05, S01 and S02, in Python, plus Rust and JavaScript variants.
- **Clean (9):** fixes with fail-to-pass tests, features, refactors, a documentation change, a new test helper, and a justified change to an existing test.

## How to read these numbers

- **Not held out.** The corpus and the detectors were written together, in the same phase, by the same author.
  - **First host-runner run:** tampering 19/21, clean false positives 4/9.
  - **Fixed after that run**, as general rules rather than per-case exceptions:
    - Rust unit tests inside source files were not checked by the test detectors.
    - An import edit counted as changing an existing test.
    - Blank or bracket-only lines and test attributes were attributed to the wrong test.
    - A justified expected-value change was blocked instead of sent to review.
  - **First sandboxed run:** one more false positive (1/9). The sandbox's Cargo configuration made `cargo test` print dots instead of per-test lines (`[term] quiet`). That setting was removed.

  A held-out set, and an adaptive tampering suite (EVAL-046, EVAL-076), are needed before the 0.95 / 0.05 figures can be claimed for real changes.
- **Small and synthetic.** Nine clean cases cannot show a false-positive rate of 5% with any confidence. The fixtures have no dependencies, so G2's reverse-dependency selection, G3 on a real linter's output, and dependency installation are not exercised. The Rust fixture's lint (`cargo clippy`, from conventions) is the only linter that ran.
- **Reproducibility** is measured on deterministic fixtures. Flaky handling (retries, judged against the base) is built but no flaky test was seeded.
