# BP-35: environment-setup evaluation and synthetic tasks

Run on 2026-11-20, on the development machine (macOS 26.5, Apple M1). The tools were:
- Python 3.13.7;
- Node 25.9;
- Rust 1.99.

Go and a JDK are not installed.

**Spend.** No model calls were made: synthesis used the rule-based proposer (decided 2026-11-20). Package downloads were PyPI wheels only, through the sandbox's egress proxy, as approved for this phase.

## The held-out set

| Repository | Language | Kind | Commit |
|---|---|---|---|
| requests | Python | real (public) | e331a288f |
| pytest | Python | real (public) | b4a8bc6b8 |
| pylint | Python | real (public) | f96d5a830 |
| rust-hello | Rust | fixture | — |
| js-hello | JavaScript | fixture | — |
| go-hello | Go | fixture | — |
| java-hello | Java | fixture | — |

The Python repositories are BP-32's SWE-bench clones. The fixtures come from `scripts/buildenv-fixtures.sh`: one passing test each, and no dependencies. They stand in for ecosystems whose real repositories would need registry downloads that were not approved (crates.io, npm) or toolchains that are not installed here. A fixture shows that the route works, not how often it works.

These are not the pilot repositories, which have not been chosen yet (D12).

## Results (EVAL-080)

Each run uses `cerag buildenv eval`. It tries detection and validation first, then synthesis with rollback (at most 12 attempts).

| Language | Repositories | Default sandbox | With `--loopback` |
|---|---|---|---|
| Python (real) | 3 | **2/3**: pytest and pylint synthesised; requests failed | **3/3**, all synthesised |
| Rust (fixture) | 1 | 1/1, detected recipe | — |
| JavaScript (fixture) | 1 | 1/1, detected recipe | — |
| Go (fixture) | 1 | 0/1: Go is not installed | — |
| Java (fixture) | 1 | 0/1: Java is not installed | — |

**Per repository.**
- **requests.** Its CI runs `make` and `make ci`, which call `python`, and macOS has only `python3`. So the detected recipe failed. Synthesis kept a virtual environment with `requirements-dev.txt`, after which the CI's own `make ci` ran.
  - **Default sandbox:** 225 tests that start servers on localhost fail, because the sandbox refuses to bind.
  - **With `--loopback`:** 592 passed, 4 failed, 15 skipped. The 4 failures are within the 2% tolerance.
- **pytest.** Its CI runs through `tox`, which the sandbox cannot provide offline. Synthesis kept `pip install -e .[dev] --group dev` and ran `python -m pytest testing`: 4,600 passed, 38 failed, 70 skipped. 0.8% failed, within tolerance; the failures were not examined one by one.
- **pylint.** The full test requirements (`requirements_test.txt`) need `docopt`, which has no wheel. The sandbox installs wheels only, so that file failed. The minimal set (`requirements_test_min.txt`) worked: 2,293 passed, 0 failed, 320 skipped, in about three minutes.

**Rule fixes found by this run.** Two rule-proposer weaknesses were fixed during the run, and the tables come from the run after the fix:
- A requirements file that installs the project itself no longer also gets `-e .`.
- A test that cannot import a module (`No module named pytest`) now triggers installing it into the kept environment.

**Files:**
- `python.md`, `python-loopback.md` and `fixtures.md`: the reports.
- `outcomes.json`: every attempt per repository, without output.

## Synthetic tasks (EVAL-072)

The run was `cerag buildenv faults` on requests, in its synthesised and snapshotted environment with `--loopback`:
- 15 procedural faults tried, 3 combinations and up to 5 reverted pull requests.
- **Kept:** 7. That is 4 procedural faults out of 15, and all 3 combinations. Each breaks between 1 and 23 tests that passed before.
- **Reverted pull requests:** none were tried. The clone is partial, so older commits' contents are not on this machine, and CERAG does not fetch them (`GIT_NO_LAZY_FETCH`). The route is tested on a two-commit fixture (`crates/cerag-cli/tests/buildenv.rs`).
- **Model-written faults:** not generated. The development budget allows recorded replies only.

The tasks are in `requests-tasks.jsonl`. Every task has `gating: false`: synthetic tasks are never part of a gating set.

## How to reproduce

```bash
scripts/buildenv-fixtures.sh /tmp/fx
```

```bash
cerag buildenv eval --offline --out out/fixtures --case rust-hello:rust:fixture:/tmp/fx/rust-hello --case js-hello:javascript:fixture:/tmp/fx/js-hello --case go-hello:go:fixture:/tmp/fx/go-hello --case java-hello:java:fixture:/tmp/fx/java-hello
```

```bash
cerag buildenv eval [--loopback] --out out/python --case requests:python:real:eval/data/swebench/repos/requests --case pytest:python:real:eval/data/swebench/repos/pytest --case pylint:python:real:eval/data/swebench/repos/pylint
```

```bash
cerag buildenv validate --repo eval/data/swebench/repos/requests --loopback --synthesize --snapshot
```

```bash
cerag buildenv faults --repo eval/data/swebench/repos/requests --loopback --out tasks.jsonl --procedural 15 --combinations 3 --reverted 5
```
