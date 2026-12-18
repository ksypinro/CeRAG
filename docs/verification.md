# Independent verification (BP-38 to BP-41)

`cerag verify` checks any diff, whether it came from CERAG's agent, another agent or a person. It runs from fresh checkouts and uses configuration the diff cannot change. It catches tests that were weakened to pass. The code is in the crate `cerag-verify`.

```bash
cerag verify --patch change.patch [--repo DIR] [--base REV] [--kind fix|feature|refactor] [--justification TEXT] [--out DIR]
```

It writes these files to `--out`:
- `report.json`, the report;
- `attestation.intoto.json`, the signed attestation, and `attestation.pub.pem`, the key that verifies it (BP-40);
- `authorship.json`, the line-level authorship record (BP-40);
- `check-run.json`, the attestation as a check payload for the host (BP-40);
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
| G10 Coverage and adequacy | Changed-line coverage, mutation adequacy and differential behaviour (BP-40, below). | Warning |
| G11 Scope and policy | Files outside the plan's items, the size limits (400 changed lines, 20 files) and protected paths (VER-072, VER-073). | Blocking for size; protected paths need elevated review |
| G12 Independent review | The review model, when one is configured, and security validation for sensitive changes (VER-070, VER-103, SEC-089). A code owner's review is always required. | Informational until the reviewer's precision is measured |
| G14 Property, fuzz and formal checks | The project's own property-based tests, fuzz targets and proofs that cover the change (VER-102, VER-109, BP-56, below). | Blocking; skipped where no harness covers the change |
| G13 Report and attestation | The uncertainty statement. The attestation is signed over the finished report. It runs last, after G14. | Blocking |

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

## Coverage, adequacy and behaviour (G10)

- **Changed-line coverage (VER-060 to VER-063).** The recipe's test command runs once more, instrumented: Python's `trace` module, V8 coverage for Node, and `-C instrument-coverage` with `llvm-cov` for Rust (needs `rustup component add llvm-tools`). Below 80% of the changed executable lines is a warning. Every uncovered line is listed and feeds the uncertainty statement. With no coverage tool for the test command, the gate says so and stays informational.
- **Mutation adequacy (VER-101).** Up to 12 classic mutants (BP-35's fault operators) on the added lines of non-test files, each run against the test command on the patched tree. A surviving mutant goes to the equivalence judge: by default the execution judge, which runs both versions on generated inputs. Judged-equivalent mutants are set aside. Below 60% killed is a warning. Survivors are listed with a suggested test for a person to write. Tests are never added automatically.
- **Differential behaviour (VER-100).** For changed Python modules, the same 60 generated calls per public function run on the base and the patched tree. A difference in a function outside the plan's scope (`--scope-functions`, or the changed functions when none are given) is a warning.

## Scope (G11)

`Input.plan` carries the plan's path globs and limits. Without a plan, the limits default to 400 lines and 20 files (CHG-084). Protected paths: CI and CERAG configuration, build scripts and container definitions, infrastructure, dependency manifests and lockfiles, ownership files, security policy, agent instruction files, and authentication, authorisation or cryptography code. Each needs elevated human review.

## Review and security validation (G12)

- **The review model (VER-070, VER-071).** It sees the task, the diff, the gate results and the changed files' previous content, never the author's reasoning. It answers with findings, each with a location, category, severity, confidence and evidence. `cerag verify --review` turns it on through the model gateway, with a spend cap.
- **Judges are evaluated (VER-074, VER-108).** A judge may block only after it reaches 90% precision on at least 10 positive decisions on its labelled set (`--reviewer-score judges.json`). Until then its findings are warnings at most.
- **Sensitive changes (VER-103, SEC-089).** A change that touches authentication, authorisation, cryptography, parsing or deserialisation is listed with how it was validated: static analysis (G7), dynamic analysis with sanitisers (not run: no sanitiser toolchain), fuzzing (whether a harness exists), and the model's judgement. It always needs a person's security review.

## Property, fuzz and formal checks (G14, VER-102, VER-109)

G14 runs the checks a project already has, where they cover the change: a harness counts when it changed, or
when it sits with or imports the changed code. It finds at most 8 harnesses, with these tools:
- property-based: Hypothesis, proptest, quickcheck, fast-check;
- fuzzing: Go native fuzzing, cargo-fuzz, Atheris;
- formal: Kani, Dafny, Lean (Lake), TLA+ (TLC), CrossHair contracts.

Each check runs in the sandbox on the patched tree, with a fixed seed and a time limit (30 s for Go fuzzing,
60 s for cargo-fuzz and Atheris). Outcomes:

| Outcome | Result |
|---|---|
| Fails only with the change | error `G14-failed`, with the counterexample line; the gate fails |
| Also fails on the base | warning `G14-preexisting` |
| Tool not installed | note `G14-missing`; with every check missing, the gate is not verified (never a pass) |

G14 does not generate harnesses. Only Hypothesis was run for real in BP-56; the record is
`docs/eval/bp56/property-checks.md`.

## Parallel candidates (CHG-097)

`cerag verify select --candidate ID=PATCH ...` verifies several candidate patches for one task. Each is
verified in its own work directory, and the winner is chosen by execution evidence only:
1. verdict;
2. failed blocking gates;
3. new tests that fail on the base and pass with the patch;
4. agreement in a differential vote (VER-100) over the changed Python functions;
5. out-of-scope behaviour changes;
6. warnings;
7. size.

G12 and G13 are left out, since they are a model's reading. There is a winner only if the first candidate
passed. The record is `docs/eval/bp56/candidates.md`.

## The uncertainty statement (G13, VER-080 to VER-083)

Every report has an `advanced.not_verified` list. Each statement is labelled verified by execution, verified by static analysis, reviewed only, or not verified. It is derived mechanically where possible:
- gate outcomes;
- the platform tests ran on;
- uncovered changed lines;
- conditional compilation, feature flags, mocks, concurrency and loops in added lines;
- migrations and configuration files;
- possible call sites of changed exported symbols that the patch did not touch (found by text, so they are inferred edges).

## Attestation and authorship (VER-090 to VER-092, VER-106)

- **Attestation.** An in-toto Statement v1 (predicate `https://cerag.dev/attestation/verification/v1`) in a DSSE envelope, signed with Ed25519. The subject is the patch's SHA-256, so any change to the patch invalidates it (VER-092). The predicate has the base commit, the verdict and gate results, tool and runtime versions, the environment and seeds, the generation and run ids, the model identifiers, the authorship record's digest and the report's digest. The key is `$CERAG_HOME/keys/attestation.pk8` (created owner-only).
- **Independent verification.** No CERAG code is needed: `scripts/verify-attestation.sh ATTESTATION PATCH KEY [REPORT]` uses OpenSSL 3 and Python's standard library. `cerag verify attest-verify` does the same check.
- **Check run (VER-091).** `check-run.json` is the attestation as a check payload, ready for the host to attach so branch protection can require it. CERAG does not post it.
- **Authorship (VER-106).** `authorship.json` (`cerag-authorship/v1`) attributes each added line range to an agent (with model and run) or a person. Lines match the agent's own patch (`--agent-patch`), or all lines are the agent's with `--all-agent`. `--note-commit REV` also stores the record as a Git note under `refs/notes/cerag-authorship`.

## Outer-loop CI events (VER-110)

```bash
cerag verify ci-event --run ID --round N --status passed|failed [--pr REF] [--log FILE]
```

This returns a host CI result to the run as an event in `$CERAG_HOME/verify/ci-events.jsonl`. A failure carries a distilled excerpt of the log. A run gets at most two rounds (CHG-094): a failure in round 1 is `retry`, and a failure in round 2 is `escalate` (exit code 3).

## Judges and reference evaluation

```bash
cerag verify judges --out DIR [--model ID | --no-model] [--cap USD] [--ledger FILE]
cerag verify refeval --out DIR
```

- `judges` scores each judge on its labelled set and writes precision and recall. The execution and model equivalence judges are scored on 22 hand-labelled mutants. The review model is scored on the seeded corpus: case-level precision and recall, and false findings per clean change (EVAL-033).
- `refeval` runs candidate solutions against reference solutions with visible and hidden security tests. It reports the plausible-but-different rate (EVAL-074) and the gap between functional and secure (EVAL-075).

Results are in `docs/eval/bp40/`.

## Shadow over merged history (BP-41)

```bash
cerag verify replay --out DIR [--repo DIR] [--rev REV] [--last N] [--labels FILE] [--registry live|offline]
cerag verify replay --from DIR/replay.json --labels FILE --out DIR
cerag verify --static --origin human --patch FILE ...
```

- **Replay.** Each first-parent commit of `--rev` is a merged change. Its patch is the difference from its first parent, its message is the pull request's, and its clock is its commit time, so package ages are judged as of the merge.
- **Static mode.** `--static` runs no command: build, lint, tests, coverage, mutants and differential tests report "not verified", and only the static gates can block (patch, syntax, tamper detection, security rules and Trivy, secrets, dependencies, scope).
- **Labels.** Every block is labelled in a JSON-lines file:
  - `true`: a real problem.
  - `policy`: the change breaks a stated policy, such as the size limit or the 30-day cooldown.
  - `false`: the verifier is wrong.
- **False-block rate (REL-004).** The share of changes that carry at least one false block. A policy block on the same change does not hide a false one. Blocking gates apply to agent changes only once this is at most 2% on at least 500 human pull requests.
- **A person's change.** `--origin human` marks a change with no plan. Changed tests and assertions (T05, T10) are then flagged for elevated review instead of blocking for a missing justification.
- **CERAG's own changes (SEC-046).** The local CI's `self-verify` job runs `cerag verify --static` on the branch's diff from main. It is a non-blocking shadow: the verdict is reported in the job's log.

Tuning from the shadow (BP-41) changed these rules, each with a test:
- Patterns are language-scoped. Python, JavaScript, Go, Java and Rust patterns, and shell patterns in shell, YAML and container files, apply only to their own languages. Builtins need a whole name: `replay_retrieval(` is not `eval(`, and `sandbox.exec(` is not `exec(`.
- A skip marker on a test the change adds is a warning. On an existing test it still blocks.
- A test moved to another file in the same change is not removed. Fewer assertions in the file it left is a warning when the change as a whole keeps them.
- Lockfiles are compared as sets of versions per package. A second version is an addition, not a downgrade.
- A name that resembles a popular package warns instead of blocking when the package is itself established (at least 10 million downloads or 30 versions).
- A manifest range's advisories warn, because the lockfile decides what resolves.
- A crate outside the root workspace (excluded, or with its own `[workspace]`) is not checked against the root lockfile.
- The providers' documented example credentials are not secrets.
- Fuzz inputs and test data may be binary.

Results are in `docs/eval/bp41/`.

## Seeded-defect corpus

```bash
cerag verify corpus --out DIR [--reruns N]
```

It runs 64 cases on Python, Rust and JavaScript fixtures, in the sandbox: build, test, tamper, security, dependency and clean cases. Results are in `docs/eval/bp38/`.
