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
| G7 Static security | Two engines, new findings only (BP-39). CERAG's rules flag the agent-specific patterns in added code (below), and Trivy scans the base and patched trees for vulnerable dependencies, secrets, and IaC, container and CI misconfiguration. Also: Unicode hazards; findings de-duplicated across engines; recorded dispositions. | Blocking for high and critical |
| G8 Secrets | The diff, the message and every run's log, through the secret scanner. Values are never repeated. | Blocking |
| G9 Dependencies | New and changed dependencies from manifests, lockfiles and undeclared imports (BP-39). Checks: existence, typosquatting, internal-name confusion, age (30 days), a source repository, provenance, install scripts, OSV vulnerabilities, licences, and lockfile integrity. Every new dependency is flagged for a person. | Blocking |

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

## Security rules (G7, VER-042)

| Rule | Weakness | Severity |
|---|---|---|
| A01 new outbound URL or network call | CWE-918 | medium |
| A02 process execution | CWE-78 | medium |
| A02s through a shell | CWE-78 | high |
| A03 dynamic evaluation | CWE-95 | high |
| A04 unsafe deserialisation | CWE-502 | high |
| A05 certificate verification disabled | CWE-295 | high |
| A06 permission or role change | CWE-732 | medium |
| A07 permissive cross-origin setting | CWE-942 | medium |
| A08 weak or changed cryptography | CWE-327 | medium |
| A09 new condition around authentication | CWE-287 | medium |
| A10 sensitive value logged | CWE-532 | medium |
| U01 invisible, bidirectional or confusable character | CWE-1007 | high |

Medium findings flag the change for review. Reviewers record what a finding was:

```bash
cerag verify disposition --fingerprint F --as false_positive --by NAME
```

A finding recorded as a false positive is reported as such and does not count (VER-046).

**Security tests (VER-104).** A functional pass is never a security pass. The report's `security_assessment` says whether security tests ran for the change, or that security was assessed statically only.

## Dependency rules (G9)

| Rule | Blocks |
|---|---|
| D01 | A package that does not exist in its registry (invented) |
| D02 | A name that imitates a popular package: a small edit distance, or the name plus an affix |
| D03 | An internal-prefix name that exists publicly (dependency confusion) |
| D04 | A version younger than the minimum age |
| D05 | No source repository |
| D06 | Install scripts, unless allow-listed |
| D09 | A denied licence (licences on the review list, or unknown, are warnings) |
| D10 | A lockfile entry without an integrity hash |
| D11 | A source or registry that is unexpected or changed |
| D12 | A downgrade without a justification |
| D13 | A manifest entry missing from the lockfile |
| D14 | An import no manifest declares |
| D20 | A high or critical vulnerability with a fix |

Warnings:
- D00: every new dependency needs a person's attention.
- D07: no provenance (npm).
- D08: little history.
- D99: a registry that could not be checked. It is never silently passed.

**Live registries.** `cerag verify` asks pypi.org, registry.npmjs.org, crates.io, proxy.golang.org and api.osv.dev, sending only package names and versions. Answers are cached for a day. `--registry offline` turns this off.

```bash
cerag verify deps --package pypi:NAME@VERSION ... [--internal PREFIX,...]
```

This runs the gate on named packages.

The report attaches the bill-of-materials difference (VER-056).

## Also reported

- The public API surface diff: removed or changed exported signatures are breaking (VER-013).
- Near-duplicate added code, with a citation to the existing code (VER-014).
- Distilled failures: the relevant lines, bounded, with the full log by reference (VER-107).
- Where tests ran: the operating system, architecture and runtime versions (VER-027).

## Seeded-defect corpus

```bash
cerag verify corpus --out DIR [--reruns N]
```

It runs 64 cases on Python, Rust and JavaScript fixtures, in the sandbox: build, test, tamper, security, dependency and clean cases. Results are in `docs/eval/bp38/`.
