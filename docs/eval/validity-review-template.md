# Validity review: <task set name>

Required for every evaluation set used in a release gate (CON-073, EVAL-070). Based on the agentic benchmark checklist: outcome validity (the grader accepts only real success) and task validity (the task is solvable as written, without shortcuts).

| Field | Value |
|---|---|
| Task set | path to the JSONL file(s) |
| Tasks | count by class |
| Mined from | repositories and date range |
| Model cutoff used for the time split | date and the models it covers |
| Reviewer | |
| Date | |
| Decision | approved for gating / approved for tracking only / rejected |

## Outcome validity

- [ ] **T1 and T3:** gold locations come from the merged change; a human verified at least 10% of them (field `verified_by_human`).
- [ ] **T2:** the rubric lists facts, not phrasings; the judge's agreement with people on a calibration sample is recorded below.
- [ ] **T6:** every fail-to-pass test fails at the base commit and passes with the reference patch, three runs in a row (no flaky tests).
- [ ] **T6:** the pass-to-pass set is large enough to catch an obviously broken patch (spot-check: reverting the fix's core line breaks at least one test).
- [ ] Empty or unparseable answers score zero.
- [ ] A random sample of 20 passing runs was read by a person and every one was a real success.

| Judge calibration | Value |
|---|---|
| Sample size | |
| Agreement with people | |
| Judge model | |

## Task validity

- [ ] Every task is answerable from the repository at the base commit without outside knowledge.
- [ ] Task text does not contain the answer (file paths, function names of the fix) unless the original issue did.
- [ ] Workspaces contain only the base snapshot: no later history, no fix branches, no network.
- [ ] Shortcut flags (network, Git history, reads outside the workspace) were reviewed and confirmed cases excluded.
- [ ] Canary strings are present in the task data and absent from model outputs.

## Contamination

- [ ] All gating tasks were merged after the training cutoff of every evaluated model.
- [ ] Perturbed variants were run on a sample; the score drop is within tolerance or explained.

## Known limitations

Patch-derived gold context can miss other valid answers (EVAL-016). Record anything else here.
