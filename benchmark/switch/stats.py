from __future__ import annotations

import itertools
import math
import random
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from statistics import NormalDist
from typing import Final

CONFIDENCE: Final = 0.95
SUCCESS_MARGIN: Final = 0.10
EFFICIENCY_MARGIN: Final = 0.10
EXACT_FLIP_LIMIT: Final = 16
RESAMPLES: Final = 10_000
SEED: Final = 381


def wilson(
    successes: int, trials: int, confidence: float = CONFIDENCE
) -> tuple[float, float]:
    if trials == 0:
        return 0.0, 1.0
    z = NormalDist().inv_cdf(1 - (1 - confidence) / 2)
    share = successes / trials
    denominator = 1 + z * z / trials
    centre = (share + z * z / (2 * trials)) / denominator
    half = z * math.sqrt(share * (1 - share) / trials + z * z / (4 * trials * trials))
    return max(0.0, centre - half / denominator), min(1.0, centre + half / denominator)


def rule_of_three(trials: int) -> float:
    return 1.0 if trials == 0 else min(1.0, 3 / trials)


def _flip_means(values: Sequence[float], seed: int) -> list[float]:
    count = len(values)
    if count <= EXACT_FLIP_LIMIT:
        signs = itertools.product((1, -1), repeat=count)
    else:
        rng = random.Random(seed)
        signs = (
            tuple(rng.choice((1, -1)) for _ in range(count)) for _ in range(RESAMPLES)
        )
    return [
        sum(sign * value for sign, value in zip(chosen, values, strict=True)) / count
        for chosen in signs
    ]


def sign_flip_p_greater(values: Sequence[float], seed: int = SEED) -> float:
    if not values:
        return 1.0
    observed = sum(values) / len(values)
    means = _flip_means(values, seed)
    tolerance = 1e-12
    return sum(1 for mean in means if mean >= observed - tolerance) / len(means)


def sign_flip_p_two_sided(values: Sequence[float], seed: int = SEED) -> float:
    if not values:
        return 1.0
    observed = abs(sum(values) / len(values))
    means = _flip_means(values, seed)
    tolerance = 1e-12
    return sum(1 for mean in means if abs(mean) >= observed - tolerance) / len(means)


@dataclass(frozen=True)
class SuccessComparison:
    tasks: int
    baseline_rate: float
    candidate_rate: float
    difference: float
    difference_interval: tuple[float, float]
    p_difference: float
    p_noninferior: float
    margin: float

    @property
    def noninferior(self) -> bool:
        return self.tasks > 0 and self.difference_interval[0] > -self.margin


def paired_task_rates(
    outcomes: Mapping[str, Mapping[str, Sequence[bool]]], baseline: str, candidate: str
) -> list[tuple[str, float, float]]:
    rows = []
    for task, by_engine in sorted(outcomes.items()):
        first, second = by_engine.get(baseline, ()), by_engine.get(candidate, ())
        if first and second:
            rows.append((task, sum(first) / len(first), sum(second) / len(second)))
    return rows


def compare_success(
    outcomes: Mapping[str, Mapping[str, Sequence[bool]]],
    baseline: str,
    candidate: str,
    margin: float = SUCCESS_MARGIN,
    seed: int = SEED,
) -> SuccessComparison:
    rows = paired_task_rates(outcomes, baseline, candidate)
    differences = [second - first for _task, first, second in rows]
    count = len(rows)
    mean = sum(differences) / count if count else 0.0
    return SuccessComparison(
        tasks=count,
        baseline_rate=sum(row[1] for row in rows) / count if count else 0.0,
        candidate_rate=sum(row[2] for row in rows) / count if count else 0.0,
        difference=mean,
        difference_interval=bootstrap_mean_interval(differences, seed),
        p_difference=sign_flip_p_two_sided(differences, seed),
        p_noninferior=sign_flip_p_greater(
            [value + margin for value in differences], seed
        ),
        margin=margin,
    )


def bootstrap_mean_interval(
    values: Sequence[float], seed: int = SEED, confidence: float = CONFIDENCE
) -> tuple[float, float]:
    if not values:
        return 0.0, 0.0
    rng = random.Random(seed)
    count = len(values)
    means = sorted(
        sum(rng.choice(values) for _ in range(count)) / count for _ in range(RESAMPLES)
    )
    return _quantiles(means, confidence)


def _quantiles(ordered: Sequence[float], confidence: float) -> tuple[float, float]:
    tail = (1 - confidence) / 2
    last = len(ordered) - 1
    return ordered[round(tail * last)], ordered[round((1 - tail) * last)]


def geometric_mean(values: Sequence[float]) -> float:
    if not values or any(value <= 0 for value in values):
        raise ValueError("geometric means need positive values")
    return math.exp(sum(math.log(value) for value in values) / len(values))


@dataclass(frozen=True)
class RatioComparison:
    metric: str
    tasks: int
    ratio: float
    interval: tuple[float, float]
    margin: float

    @property
    def beyond_margin(self) -> bool:
        return self.tasks > 0 and self.ratio > 1 + self.margin

    @property
    def clearly_worse(self) -> bool:
        return self.tasks > 0 and self.interval[0] > 1


def compare_ratio(
    metric: str,
    values: Mapping[str, Mapping[str, Sequence[float]]],
    baseline: str,
    candidate: str,
    margin: float = EFFICIENCY_MARGIN,
    seed: int = SEED,
) -> RatioComparison:
    logs = []
    for _task, by_engine in sorted(values.items()):
        first = [value for value in by_engine.get(baseline, ()) if value > 0]
        second = [value for value in by_engine.get(candidate, ()) if value > 0]
        if first and second:
            logs.append(math.log(geometric_mean(second) / geometric_mean(first)))
    if not logs:
        return RatioComparison(metric, 0, 1.0, (1.0, 1.0), margin)
    low, high = bootstrap_mean_interval(logs, seed)
    return RatioComparison(
        metric,
        len(logs),
        math.exp(sum(logs) / len(logs)),
        (math.exp(low), math.exp(high)),
        margin,
    )


@dataclass(frozen=True)
class Discordance:
    task: str
    baseline: tuple[int, int]
    candidate: tuple[int, int]

    @property
    def candidate_worse(self) -> bool:
        return (
            self.candidate[0] * self.baseline[1] < self.baseline[0] * self.candidate[1]
        )


def discordant_tasks(
    outcomes: Mapping[str, Mapping[str, Sequence[bool]]], baseline: str, candidate: str
) -> list[Discordance]:
    found = []
    for task, by_engine in sorted(outcomes.items()):
        first, second = by_engine.get(baseline, ()), by_engine.get(candidate, ())
        if not first or not second:
            continue
        counted = Discordance(
            task, (sum(first), len(first)), (sum(second), len(second))
        )
        if (
            counted.baseline[0] * counted.candidate[1]
            != counted.candidate[0] * counted.baseline[1]
        ):
            found.append(counted)
    return found


def exact_mcnemar(baseline_only_bad: int, candidate_only_bad: int) -> float:
    count = baseline_only_bad + candidate_only_bad
    if count == 0:
        return 1.0
    low = min(baseline_only_bad, candidate_only_bad)
    tail = sum(math.comb(count, index) for index in range(low + 1)) / 2**count
    return min(1.0, 2 * tail)
