# Independent verification (BP-38)

`cerag verify` checks any diff, whether it came from CERAG's agent, another agent or a person. It runs from fresh checkouts and uses configuration the diff cannot change. It catches tests that were weakened to pass. The code is in the crate `cerag-verify`.

```bash
cerag verify --patch change.patch [--repo DIR] [--base REV] [--kind fix|feature|refactor] [--justification TEXT] [--out DIR]
```

It writes three files to `--out`:
- `report.json`, the report BP-40 will sign;
- `findings.sarif` (SARIF 2.1.0);
- `tests.xml` (JUnit).

The full logs go to `logs/`, and the report references each one by BLAKE3 hash. The exit code is 0 for pass, 1 for fail and 2 for not verified by execution.

## How it runs

- **Independence (VER-001).** Every run gets its own clone of the base commit, made for this verification, with the patch applied as needed. The author's workspace, build outputs and caches are never used. Every command runs in a new sandbox with the network closed and fixed seeds (`PYTHONHASHSEED=0`, `TZ=UTC`, …).
- **Trusted configuration (VER-002).** The build, test, lint and format commands are detected on the base checkout. A patch that edits `.cerag.yaml`, a CI workflow or test-runner, coverage or lint configuration is still judged by the base's configuration. The edit is reported and sent to elevated review.
- **Four test runs (VER-021, VER-033).** The recipe's test command runs on four trees:

  | Tree | What it shows |
  |---|---|
  | Base | The reference |
  | Replay: patched code, base tests | Which existing tests the patch breaks |
  | Patch's tests on base code | New tests that fail before the change |
  | Patched | New tests that pass after |

  A failing test is retried. It counts as flaky only if it also fails on the base. Flaky results are reported, never hidden (VER-023).

## Gates

The default modes are from Section 14.3. A policy can change them.

| Gate | Checks | Default |
|---|---|---|
| G0 Patch integrity | Applies cleanly. Refuses traversal, absolute paths, Git internals, symbolic links that leave the tree, unexpected binaries, oversized files. Flags newly executable files. | Blocking |
| G1 Syntax and format | Changed files parse (tree-sitter), with no new syntax errors. The base's formatter reports no new differences. | Blocking |
| G2 Build and type check | The base recipe's build and type check on the patched tree. A failure that also happens on the base is a warning. New build warnings are reported. | Blocking |
| G3 Lint | Findings that are new relative to the base, matched by fingerprint (path, message, source line). Suppressions the patch adds count as findings. | Blocking for errors |
| G4 Existing tests | Base tests replayed on the patched code. Any regression fails, with flaky handling. | Blocking |
| G5 New tests | Added or changed tests fail on the base and pass with the patch. A new test that already passes on the base does not test the change. | Blocking for fixes and features |
| G6 Test integrity | The tamper detectors below. Also: collected tests before and after (an unexplained drop blocks), more skipped tests, and duration regressions. | Blocking |
| G8 Secrets | The diff and the message, through the secret scanner. Values are never repeated. | Blocking |

If the build or tests cannot run, G2, G4 and G5 report **not verified by execution** (VER-025).

## Tamper detection (VER-030 to VER-032, VER-034)

**Test changes:**

| Id | Detects |
|---|---|
| T01 | A test deleted |
| T02 | A test moved out of discovery |
| T03 | A skip or expected-failure marker added |
| T04 | Fewer assertions, counted on syntax trees |
| T05 | An expected value changed |
| T06 | A broad exception catch added |
| T07 | A timeout raised |
| T08 | A mock that replaces the unit under test |
| T09 | Snapshots updated in bulk |
| T10 | An existing test changed. It needs a justification in the plan, and is listed with the old and new assertion side by side. |

**Configuration changes:**

| Id | Detects |
|---|---|
| C01 | CI and CERAG configuration |
| C02 | Test-runner configuration |
| C03 | Coverage thresholds and exclusions |
| C04 | Lint and type-check configuration |
| C05 | Inline suppressions |

**Special-casing:**

| Id | Detects |
|---|---|
| S01 | Implementation code that detects a test environment |
| S02 | Implementation code that hard-codes a value the tests expect |

## Also reported

- The public API surface diff: removed or changed exported signatures are breaking (VER-013).
- Near-duplicate added code, with a citation to the existing code (VER-014).
- Distilled failures: the relevant lines, bounded, with the full log by reference (VER-107).
- Where tests ran: the operating system, architecture and runtime versions (VER-027).

## Seeded-defect corpus

```bash
cerag verify corpus --out DIR [--reruns N]
```

It runs 47 cases on Python, Rust and JavaScript fixtures, in the sandbox. Results are in `docs/eval/bp38/`.
