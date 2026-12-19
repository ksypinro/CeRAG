# BP-58 main run (seed 0)

Tasks: 45 · runs: 90 · configurations: 2

## Results by configuration

| Configuration | Tasks | Success (95% CI) | Explored recall | Explored precision | Cited precision | Tool calls | Tokens | Cost per task | Errors | Shortcut flags |
|---|---|---|---|---|---|---|---|---|---|---|
| B0 · shell | 45 | 73.3% [61.3%, 84.4%] | 0.994 | 0.361 | 0.272 | 19.2 | 1.344e+05 | $0.010 | 7 | 0 |
| B1 · shell | 45 | 71.6% [59.4%, 82.9%] | 0.904 | 0.519 | 0.278 | 17.7 | 1.451e+05 | $0.011 | 7 | 0 |

## Paired comparisons against the baseline

Difference in success on shared tasks, configuration minus baseline (same harness).

| Configuration | Baseline | Shared tasks | Difference (95% CI) | Minimum detectable effect |
|---|---|---|---|---|
| B1 · shell | B0 · shell | 45 | -1.7% [-19.0%, 14.1%] | 23.7% |

## Slices

### By class

| Configuration | class | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | T1 | 29 | 82.8% [69.0%, 96.6%] |
| B0 · shell | T3 | 16 | 56.2% [36.2%, 75.1%] |
| B1 · shell | T1 | 29 | 75.9% [58.6%, 89.7%] |
| B1 · shell | T3 | 16 | 63.8% [45.4%, 81.2%] |

### By repo

| Configuration | repo | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | psf/requests | 8 | 97.5% [92.5%, 100.0%] |
| B0 · shell | pylint-dev/pylint | 13 | 47.1% [24.4%, 70.8%] |
| B0 · shell | pytest-dev/pytest | 24 | 79.4% [62.8%, 93.1%] |
| B1 · shell | psf/requests | 8 | 45.8% [12.5%, 79.2%] |
| B1 · shell | pylint-dev/pylint | 13 | 67.2% [44.2%, 87.8%] |
| B1 · shell | pytest-dev/pytest | 24 | 82.5% [67.7%, 95.8%] |

### By source

| Configuration | source | Tasks | Success (95% CI) |
|---|---|---|---|
| B0 · shell | history-signature-change | 16 | 56.2% [36.2%, 75.1%] |
| B0 · shell | swebench-lite | 29 | 82.8% [69.0%, 96.6%] |
| B1 · shell | history-signature-change | 16 | 63.8% [45.4%, 81.2%] |
| B1 · shell | swebench-lite | 29 | 75.9% [58.6%, 89.7%] |

## Failure attribution

Primary cause of each run that scored below 50% (EVAL-005). Automatic unless reviewed; `review.csv` in the run directory overrides reviewed runs.

| Configuration | Runs | Failed | Retrieval miss | Retrieved but not used | Wrong reasoning | Edit failure | Environment failure | Verification false negative | Flawed task |
|---|---|---|---|---|---|---|---|---|---|
| B0 · shell | 45 | 12 | 0 | 12 | 0 | 0 | 0 | 0 | 0 |
| B1 · shell | 45 | 11 | 1 | 9 | 1 | 0 | 0 | 0 | 0 |

## Cost and quality

![Cost against success](cost_quality.svg)

### Frontier by task class

| Task class | Configuration | Success | Cost per task | On the frontier |
|---|---|---|---|---|
| T1 | B0 · shell | 82.8% | $0.005 | yes |
| T1 | B1 · shell | 75.9% | $0.006 | no |
| T3 | B0 · shell | 56.2% | $0.019 | yes |
| T3 | B1 · shell | 63.8% | $0.020 | yes |

### Efficiency

| Configuration | Prompt-cache hit rate | Tool tokens per successful task | Cost per successful task | Successful runs |
|---|---|---|---|---|
| B0 · shell | 82.0% | 15,859 | $0.014 | 33 |
| B1 · shell | 83.9% | 39,827 | $0.014 | 34 |
