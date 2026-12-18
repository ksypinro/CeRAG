# Parallel candidates (CHG-097)

**Decision: ENABLE as an opt-in command (`cerag verify select`). Not wired into change runs; no
model-generated candidates were tried.** The selection is deterministic and uses only execution evidence, so
it carries no model cost of its own. What it is worth depends on the candidates. Producing several per run
multiplies a run's model cost, and that trial needs a change-run budget this phase did not approve.

## What exists

`cerag_verify::select` and `cerag verify select --candidate ID=PATCH ... [--out FILE]` choose among candidate
patches for one task in three steps.

1. **Verify each candidate.**
   - Each candidate runs the full pipeline (G0 to G14) in its own work directory, from the same base.
   - No candidate sees another's workspace.
2. **Differential vote (VER-100).**
   - The functions of the changed Python modules are called with the same generated inputs on each patched
     tree. This covers every candidate that did not fail.
   - A candidate's *agreement* is the number of other candidates that behave exactly as it does on every
     input they share.
3. **Rank.** The ranking keys, in order:
   1. verdict;
   2. fewer failed blocking gates;
   3. more new tests that fail on the base and pass with the patch;
   4. more agreement;
   5. fewer behavioural changes outside the plan's scope;
   6. fewer warnings;
   7. fewer unverified gates;
   8. the smaller change;
   9. the order given.

The review gate (G12) and the uncertainty statement (G13) are left out of the ranking: they are a model's
reading, and CHG-097 forbids choosing by a model's opinion of its own work.

- **Winner.** The first-ranked candidate wins only if it passed. Otherwise there is no winner and the command
  exits 1.
- **Report.** It records each candidate's standing, the reason for the choice, and which candidates disagree.

## Evidence

`crates/cerag-verify/tests/candidates.rs` uses four hand-written candidates for one bug fix:

| Candidate | What it is | Verdict | Agreement | Rank |
|---|---|---|---|---|
| c1 | syntax error | fail | — | 4 |
| c2 | returns 0: wrong behaviour that still compiles | pass | 0 (disagrees with c3, c4) | 3 |
| c3 | correct | pass | 1 | 2 |
| c4 | correct, every branch covered | pass | 1 | **1, winner** |

- c4 beat c3 on warnings: one branch of c3 is uncovered.
- The wrong-but-passing candidate (c2) loses on the vote. Static gates cannot tell it apart.

## Limits

- **The vote needs two or more candidates that behave alike.** With all candidates different it decides
  nothing, and the ranking falls to the gates.
- **Python only.** The vote covers changed Python modules, since differential testing (VER-100) is Python-only.
- **Not tested on real candidates.** No change run generates candidates yet. The next trial is to:
  - generate N candidates from one plan at fixed temperature on the BP-51 write-pilot tasks;
  - compare the selected patch's task success with a single candidate's, at N times the model cost.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
