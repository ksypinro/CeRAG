"""Statistics for evaluation reports (EVAL-003).

- Bootstrap confidence intervals for a mean.
- Paired comparisons: two configurations on the same tasks, resampled by task.
- Seeds: each task's score is first averaged over seeds, so seeds do not count as extra tasks.
- Minimum detectable effect: the smallest paired difference the comparison could detect with 80%
  power at the 5% level, under a normal approximation.
"""

from __future__ import annotations

import math
import random
from collections import defaultdict
from dataclasses import dataclass
from statistics import fmean, pstdev
from typing import Iterable


@dataclass(frozen=True)
class Estimate:
    mean: float
    low: float
    high: float
    n: int

    def fmt(self, pct: bool = True) -> str:
        if self.n == 0 or math.isnan(self.mean):
            return "n/a"
        if pct:
            return f"{self.mean:.1%} [{self.low:.1%}, {self.high:.1%}]"
        return f"{self.mean:.3g} [{self.low:.3g}, {self.high:.3g}]"


def _clean(xs: Iterable[float]) -> list[float]:
    return [x for x in xs if x is not None and not math.isnan(x)]


def bootstrap_mean(xs: Iterable[float], iterations: int = 2000, confidence: float = 0.95, seed: int = 0) -> Estimate:
    data = _clean(xs)
    if not data:
        return Estimate(float("nan"), float("nan"), float("nan"), 0)
    rng = random.Random(seed)
    n = len(data)
    means = sorted(fmean(rng.choices(data, k=n)) for _ in range(iterations))
    a = (1 - confidence) / 2
    return Estimate(fmean(data), means[int(a * iterations)], means[min(int((1 - a) * iterations), iterations - 1)], n)


def per_task(rows: Iterable[tuple[str, float]]) -> dict[str, float]:
    """Averages scores over seeds: {task_id: mean score}."""
    acc: dict[str, list[float]] = defaultdict(list)
    for task_id, score in rows:
        if score is not None and not math.isnan(score):
            acc[task_id].append(score)
    return {t: fmean(v) for t, v in acc.items()}


@dataclass(frozen=True)
class Comparison:
    diff: Estimate          # mean of (b - a) over shared tasks
    mde: float              # minimum detectable effect for this sample
    shared_tasks: int


def paired(a: dict[str, float], b: dict[str, float], iterations: int = 2000, seed: int = 0) -> Comparison:
    shared = sorted(set(a) & set(b))
    diffs = [b[t] - a[t] for t in shared]
    est = bootstrap_mean(diffs, iterations=iterations, seed=seed)
    sd = pstdev(diffs) if len(diffs) > 1 else float("nan")
    mde = 2.8 * sd / math.sqrt(len(diffs)) if len(diffs) > 1 else float("nan")
    return Comparison(diff=est, mde=mde, shared_tasks=len(shared))


def wilson(successes: int, n: int, z: float = 1.96) -> Estimate:
    """Proportion with a Wilson score interval: sound for small samples and for rates near 0 or 1."""
    if n == 0:
        return Estimate(float("nan"), float("nan"), float("nan"), 0)
    p = successes / n
    denom = 1 + z * z / n
    centre = (p + z * z / (2 * n)) / denom
    half = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n)) / denom
    return Estimate(p, max(0.0, centre - half), min(1.0, centre + half), n)
