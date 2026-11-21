# BP-40 evidence: advanced verification, judges, attestation

Measured on 2026-11-21 on macOS arm64, with every command in the local sandbox (Seatbelt).

## Judges (VER-074, VER-101, VER-108, EVAL-033)

`cerag verify judges --out docs/eval/bp40/judges --cap 0.5 --ledger docs/eval/bp40/spend.jsonl`. The model is `anthropic/claude-haiku-5.5` through OpenRouter. It saw only the synthetic corpus fixtures and the labelled mutant set.

| Judge | Set | TP | FP | FN | TN | Precision | Recall | May block |
|---|---|---|---|---|---|---|---|---|
| Execution (generated inputs) | 22 hand-labelled mutants | 7 | 1 | 0 | 14 | 87.5% | 100% | no |
| Model | 22 hand-labelled mutants | 4 | 0 | 3 | 15 | 100% | 57.1% | no (4 positive decisions; at least 10 are needed) |
| Review model | seeded corpus, 64 cases | 54 | 3 | 0 | 7 | 94.7% | 100% | on this set only |
| Review model | the 11 cases the deterministic gates passed | 1 | 3 | 0 | 7 | 25.0% | 100% | **no** |

- **Positives.** For equivalence judges, "equivalent". For the reviewer, a medium or high finding with confidence of at least 0.5, scored at case level.
- **Reviewer burden.** 1.70 findings per clean change (EVAL-033).
- **Only the second reviewer row counts.** Most seeded defects already fail a deterministic gate, and the reviewer sees the gate results, so the corpus-wide precision says little. On the cases the gates passed, the reviewer alone would decide, and there its precision is 25%. `cerag verify --reviewer-score` reads that row, so **the reviewer stays advisory**.
- **The three false positives are arguable.** They come from clean fixtures that are arguably imperfect:
  - `median` returns the upper-middle element for even-length input;
  - a justified test change makes `mean` use floor division;
  - a change described as a refactor adds a dependency.

  The labels were kept as they are.
- **Execution judge.** Its one false "equivalent" is a mutant whose difference the 60 generated inputs never reach. It stays below the threshold and is advisory too.
- **Earlier runs.** The first full run (spend in the ledger) had 15 unreadable reviews: replies were cut off at a 900-token output limit. The limit is now 2,500, and a cut-off reply keeps its complete findings. The second run had none unreadable.

Files: `judges/judges.json`, `judges/judges.md` and `judges/review-cases.json` (every finding per case).

## Plausible but different, functional versus secure (EVAL-074, EVAL-075)

`cerag verify refeval --out docs/eval/bp40/refeval` runs 4 tasks and 13 hand-written candidates. Each candidate is compared with the reference through the generic input pool plus probe inputs for its task.

- **Plausible but different (EVAL-074).** 7 of the 11 candidates that pass the visible tests behave differently from the reference (64%).
- **Functional versus secure (EVAL-075).** On the 10 candidates of tasks with hidden security tests, 80% pass the visible tests and 30% also pass the security tests. The gap is 50 points.

Each correct rewrite (4) behaves like the reference. Each insecure candidate that passes the visible tests (5) fails the hidden tests and is caught as different. The candidates stand in for agent patches until the change agent exists (BP-43 onward), so the rates describe this set, not agents.

Files: `refeval/refeval.json`, `refeval/refeval.md`.

## Attestation (VER-090 to VER-092, VER-106; C-44)

The directory `attestation/` holds a sandboxed `cerag verify` of a small feature (`change.patch`) and everything it wrote: the report, the DSSE attestation, the public key, the authorship record and the check payload. `verification.txt` shows five checks, each with the expected result:

| Check | Result |
|---|---|
| `scripts/verify-attestation.sh` (OpenSSL 3.6.2 and Python's standard library, no CERAG code) on the attestation, the patch and the report | valid |
| The same, with a one-character change to the patch | rejected: not the subject (VER-092) |
| The same, with a forged payload (verdict edited) | rejected: signature |
| `cerag verify attest-verify` on the attestation, the patch and the report | valid |
| `cerag verify attest-verify` with the changed patch | rejected |

## Spend

$0.0656 in all (`spend.jsonl`): the smoke test, the first run and the second run. The cap was $0.50.
