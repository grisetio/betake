from __future__ import annotations

import math
import statistics
from collections.abc import Sequence
from dataclasses import dataclass

MIB = 1024 * 1024
TIMED_COMMANDS = ("open", "observe", "click", "type", "fill", "get_attribute")
P95 = 0.95


@dataclass(frozen=True)
class HarnessSettings:
    command_iterations: int = 30
    command_warmup_rounds: int = 1


def nearest_rank(samples: Sequence[float], quantile: float) -> float:
    if not samples:
        raise ValueError("no samples")
    ordered = sorted(samples)
    rank = max(1, math.ceil(quantile * len(ordered)))
    return ordered[rank - 1]


def summarize(samples: Sequence[float]) -> dict[str, object]:
    return {
        "samples": [round(sample, 1) for sample in samples],
        "median": round(statistics.median(samples), 1),
        "p95": round(nearest_rank(samples, P95), 1),
    }
