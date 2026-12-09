"""Statistics for evaluation reports (EVAL-003).

- Bootstrap confidence intervals for a mean.
- Paired comparisons: two configurations on the same tasks, resampled by task.
- Seeds: each task's score is first averaged over seeds, so seeds do not count as extra tasks.
- Minimum detectable effect: the smallest paired difference the comparison could detect with 80%
  power at the 5% level, under a normal approximation.
- Task horizons: logistic success against log human time with a bootstrap over tasks.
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


def _sigmoid(value: float) -> float:
    if value < 0:
        e = math.exp(value)
        return e / (1 + e)
    return 1 / (1 + math.exp(-value))


def _fit_log_time(data: list[tuple[float, float]]) -> tuple[float, float] | None:
    """Fit a decreasing logit. Return no fit for separation or an unidentified slope."""
    x, y = zip(*data)
    center, spread = fmean(x), pstdev(x)
    if spread < 1e-9 or not 0 < fmean(y) < 1:
        return None
    points = [((length - center) / spread, score) for length, score in data]

    def loss(a: float, b: float) -> float:
        logits = ((a + b * length, score) for length, score in points)
        return sum(max(z, 0) - z * score + math.log1p(math.exp(-abs(z))) for z, score in logits)

    a, b = 0.0, 0.0
    for _ in range(60):
        ga = gb = aa = ab = bb = 0.0
        for length, score in points:
            p = _sigmoid(a + b * length)
            delta, weight = score - p, p * (1 - p)
            ga += delta
            gb += delta * length
            aa += weight
            ab += weight * length
            bb += weight * length * length
        det = aa * bb - ab * ab
        if det <= 1e-12:
            return None
        da, db = (bb * ga - ab * gb) / det, (aa * gb - ab * ga) / det
        if max(abs(da), abs(db)) < 1e-8:
            return (a - b * center / spread, b / spread) if b < -1e-8 else None
        old = loss(a, b)
        for power in range(20):
            step = 2.0 ** -power
            if loss(a + step * da, b + step * db) <= old:
                a, b = a + step * da, b + step * db
                break
        else:
            return None
    return None


def _crossings(fit: tuple[float, float] | None) -> dict[float, float]:
    if fit is None:
        return {}
    a, b = fit
    crossings = {}
    for p in (0.5, 0.8):
        log_minutes = (math.log(p / (1 - p)) - a) / b
        if -700 < log_minutes < 700:
            crossings[p] = math.exp(log_minutes)
    return crossings


def task_horizons(
    tasks: Iterable[tuple[float, float]], iterations: int = 1000, seed: int = 0,
) -> dict[str, object]:
    """Estimate two horizons from (human minutes, mean binary success) per distinct task."""
    if iterations < 1:
        raise ValueError("iterations must be positive")
    data = [(math.log(minutes), success) for minutes, success in tasks]
    n = len(data)
    point = _crossings(_fit_log_time(data)) if n >= 3 else {}
    result: dict[str, object] = {"tasks": n, "bootstrap_draws": iterations, "horizons": {}}
    if n < 10:
        result["reason"] = "too few tasks for a meaningful interval"
    elif not point:
        result["reason"] = "no identifiable decreasing logistic fit"
        return result
    if not point:
        return result
    draws: dict[float, list[float]] = defaultdict(list)
    if n >= 10:
        rng = random.Random(seed)
        for _ in range(iterations):
            for p, h in _crossings(_fit_log_time(rng.choices(data, k=n))).items():
                draws[p].append(h)
    lengths = [log_minutes for log_minutes, _ in data]
    values = {}
    for p, minutes in point.items():
        samples = sorted(draws[p])
        m = len(samples)
        interval = [samples[int(0.025 * m)], samples[min(int(0.975 * m), m - 1)]] if m >= 0.8 * iterations else None
        values[f"{p:.0%}"] = {
            "minutes": minutes, "confidence_interval_95": interval, "valid_draws": m,
            "extrapolated": not min(lengths) <= math.log(minutes) <= max(lengths),
        }
    result["horizons"] = values
    if n >= 10 and any(v["confidence_interval_95"] is None for v in values.values()):
        result["reason"] = "too few bootstrap draws had an identifiable fit"
    return result
