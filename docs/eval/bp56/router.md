# Learned router (TOOL-054)

**Decision: REJECT.** The learned classifier is worse than the rules alone (0.750 against 0.985 accuracy).
Used only where it is confident (the augment arm), it is still worse (0.924). The rules stay the router.
`cerag_tools::learned` and `cerag eval router` stay in place, so the test can be rerun once logged traces
exist.

## Setup

- **Classifier.** Multinomial logistic regression over hashed features (8,192 buckets):
  - words, the first word, character trigrams, a length bucket, shape signals (slashes, dots, camel case,
    regex metacharacters, quotes);
  - full-batch, 300 epochs, rate 0.5, L2 1e-4.
  - Code: `crates/cerag-tools/src/learned.rs`.
- **Data.** `eval/sets/router-queries.tsv`: 132 labelled queries in six classes.
  - The labels were written in BP-11 and BP-30, before the router was measured against them.
  - TOOL-054 asks for logged traces (EVAL-060); there are none with outcome labels yet, so this set stands in.
- **Protocol.** 5-fold cross-validation with fixed folds. There are three arms:
  - **rules:** today's router;
  - **learned:** the classifier alone;
  - **augment:** the classifier where its top probability is at least 0.6, the rules otherwise.
- **Command.** `cerag eval router --set eval/sets/router-queries.tsv --out docs/eval/bp56/runs/router`.
  It runs offline, costs nothing and takes 9 s.

## Results

| Class | Queries | rules | learned | augment |
|---|---|---|---|---|
| path | 24 | 24 | 22 | 24 |
| identifier | 24 | 24 | 21 | 24 |
| literal | 24 | 22 | 15 | 19 |
| regex | 16 | 16 | 11 | 16 |
| concept | 26 | 26 | 18 | 26 |
| change | 18 | 18 | 12 | 13 |
| **all** | **132** | **130 (0.985)** | **99 (0.750)** | **122 (0.924)** |

- The classifier was unconfident (below 0.6) on 34 of the 132 queries.
- Where it was confident it overrode the rules wrongly on 8 queries: 5 change and 3 literal. It fixed none of
  the 2 queries the rules get wrong.

## Why it lost, and what would change the decision

- **The set is small and close to the rules.** 132 queries is too few to learn surface forms that hand-written
  rules capture exactly, such as a path's slashes or a regex's metacharacters. A label set this close to the
  rules can only show whether a model matches them, not whether it does better than them.
- **The test that matters needs traces.** The useful comparison is on logged queries whose outcome shows
  whether the route served the user (EVAL-060), especially concept against change. Rerun
  `cerag eval router --set` on such an export.
- **Gate for enabling.** The augment arm must beat the rules on that set, with paired intervals above zero, as
  for the retrieval layers.

## Review

Reviewer: \_\_\_\_ Date: \_\_\_\_
