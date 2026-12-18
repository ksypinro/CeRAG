# Property-based, fuzz and formal checks (VER-102, VER-109)

**Decision: ENABLE as gate G14, blocking by default.** G14 runs only where the project already has a harness
that covers the change; everywhere else it is skipped. It is cheap where it does not apply and catches real
regressions where it does. Hypothesis is the only tool run for real in this phase; every other tool's
harness detection and outcome reading has unit tests only.

## The gate

`crates/cerag-verify/src/property.rs` and `GateId::G14`, which runs before G13.

1. **Detect.**
   - It finds at most 8 harnesses in the patched tree, scanning at most 20,000 files.
   - A harness counts when it changed, or when it sits with or imports the changed code.
   - It recognises eleven tools:
     - property: Hypothesis, proptest, quickcheck, fast-check;
     - fuzz: Go native fuzzing, cargo-fuzz, Atheris;
     - formal: Kani, Dafny, Lean (Lake), TLA+ (TLC), CrossHair contracts.
   - It does not generate harnesses. VER-102 allows "can be generated"; that is left for later.
2. **Run.**
   - Each check runs in the verification sandbox on the patched tree, with a fixed seed where the tool takes
     one.
   - Each is time-boxed by its own limit (30 s Go fuzzing, 60 s cargo-fuzz and Atheris, 5 s per CrossHair
     condition) and by the sandbox's.
3. **Judge.**

| Outcome | Result |
|---|---|
| Passes with the patch | pass |
| Fails with the patch and on the base | warning `G14-preexisting`: not caused by the change |
| Fails only with the patch | error `G14-failed`; the gate fails, with the counterexample line (for example "Falsifying example") |
| Tool not installed (exit 127 or "command not found") | note `G14-missing`. A missing tool is never a pass: if every check is missing, the gate is *not verified* (VER-025). |
| No harness covers the change | gate skipped |

## Evidence

`crates/cerag-verify/tests/property.rs` uses a project with a Hypothesis property on `clamp`. Hypothesis
6.177.1 was installed into a scratch virtualenv, with the user's approval, for this test only.

| Change | G14 |
|---|---|
| `clamp` broken (`return lo - 1`) | **fail**: fails with the patch, passes on the base: "property-based test (hypothesis) fails with the change: AssertionError: False is not true" |
| `clamp` rewritten correctly (`max(lo, min(x, hi))`) | pass |
| an unrelated `notes.py` change | skipped (no harness covers it) |

Without Hypothesis on `PATH` the test skips itself, and the gate would report `G14-missing`.

- **A narrow bug can be missed.** Hypothesis did not find an off-by-one confined to `x == hi + 1` in its
  default 100 examples. G14 runs the project's own harness at the project's settings, so it is only as strong
  as that harness.
- **Untested tools.** These are covered only by unit tests of detection and outcome reading:
  - cargo-fuzz needs a nightly toolchain;
  - Kani, Dafny, Lean, TLC, CrossHair and Go are not installed here;
  - fast-check needs its npm package (Node is present).

  Downloads were not approved for this phase.

## Cost

There is no model cost. Run time is bounded by each tool's limit: at most 8 checks, plus a rerun on the base
for each failure.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
