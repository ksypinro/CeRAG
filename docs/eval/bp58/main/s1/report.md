# BP-58 main run, seed 1, fixed system

Tasks: 45 · runs: 90 · configurations: 2

## Results by configuration

| Configuration | Tasks | Success (95% CI) | Explored recall | Explored precision | Cited precision | Tool calls | Tokens | Cost per task | Errors | Shortcut flags |
|---|---|---|---|---|---|---|---|---|---|---|
| B0 · shell | 45 | 86.9% [78.7%, 94.5%] | 0.994 | 0.335 | 0.303 | 18.1 | 1.22e+05 | $0.009 | 7 | 0 |
| B1 · shell | 45 | 89.6% [82.0%, 96.2%] | 0.922 | 0.5 | 0.398 | 17.9 | 1.515e+05 | $0.011 | 5 | 0 |

## Paired comparisons against the baseline

Difference in success on shared tasks, configuration minus baseline (same harness).

| Configuration | Baseline | Shared tasks | Difference (95% CI) | Minimum detectable effect |
|---|---|---|---|---|
| B1 · shell | B0 · shell | 45 | 2.7% [-4.6%, 11.0%] | 11.0% |

## Slices

### By class

| Configuration | class | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | T1 | 29 | 96.6% [89.7%, 100.0%] |
| B0 · shell | T3 | 16 | 69.4% [52.5%, 85.0%] |
| B1 · shell | T1 | 29 | 100.0% [100.0%, 100.0%] |
| B1 · shell | T3 | 16 | 70.8% [52.8%, 87.1%] |

### By repo

| Configuration | repo | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | psf/requests | 8 | 100.0% [100.0%, 100.0%] |
| B0 · shell | pylint-dev/pylint | 13 | 80.2% [66.3%, 92.1%] |
| B0 · shell | pytest-dev/pytest | 24 | 86.2% [72.8%, 98.3%] |
| B1 · shell | psf/requests | 8 | 100.0% [100.0%, 100.0%] |
| B1 · shell | pylint-dev/pylint | 13 | 77.3% [59.8%, 91.5%] |
| B1 · shell | pytest-dev/pytest | 24 | 92.9% [82.5%, 100.0%] |

### By source

| Configuration | source | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | history-signature-change | 16 | 69.4% [52.5%, 85.0%] |
| B0 · shell | swebench-lite | 29 | 96.6% [89.7%, 100.0%] |
| B1 · shell | history-signature-change | 16 | 70.8% [52.8%, 87.1%] |
| B1 · shell | swebench-lite | 29 | 100.0% [100.0%, 100.0%] |

## Failure attribution

Primary cause of each run that scored below 50% (EVAL-005). Automatic unless reviewed; `review.csv` in the run directory overrides reviewed runs.

| Configuration | Runs | Failed | Retrieval miss | Retrieved but not used | Wrong reasoning | Edit failure | Environment failure | Verification false negative | Flawed task |
|---|---|---|---|---|---|---|---|---|---|
| B0 · shell | 45 | 5 | 0 | 5 | 0 | 0 | 0 | 0 | 0 |
| B1 · shell | 45 | 4 | 0 | 2 | 2 | 0 | 0 | 0 | 0 |

## Cost and quality

![Cost against success](cost_quality.svg)

### Frontier by task class

| Task class | Configuration | Success | Cost per task | On the frontier |
|---|---|---|---|---|
| T1 | B0 · shell | 96.6% | $0.004 | yes |
| T1 | B1 · shell | 100.0% | $0.006 | yes |
| T3 | B0 · shell | 69.4% | $0.018 | yes |
| T3 | B1 · shell | 70.8% | $0.020 | yes |

### Efficiency

| Configuration | Prompt-cache hit rate | Tool tokens per successful task | Cost per successful task | Successful runs |
|---|---|---|---|---|
| B0 · shell | 84.8% | 14,753 | $0.010 | 40 |
| B1 · shell | 83.7% | 40,265 | $0.012 | 41 |
