| Judge | Set | TP | FP | FN | TN | Unknown | Precision | Recall | May block |
|---|---|---|---|---|---|---|---|---|---|
| execution (generated inputs) | equivalence (22 mutants) | 7 | 1 | 0 | 14 | 0 | 87.5% | 100.0% | no |
| model (anthropic/claude-haiku-5.5) | equivalence (22 mutants) | 4 | 0 | 3 | 15 | 0 | 100.0% | 57.1% | no |
| anthropic/claude-haiku-5.5 | review: corpus, all cases | 54 | 3 | 0 | 7 | 0 | 94.7% | 100.0% | yes |
| anthropic/claude-haiku-5.5 | review: cases the gates passed | 1 | 3 | 0 | 7 | 0 | 25.0% | 100.0% | no |

Reviewer burden: 1.70 findings per clean change.

Spend: $0.0317 (cap $0.50, ledger docs/eval/bp40/spend.jsonl).
