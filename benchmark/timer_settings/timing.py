from __future__ import annotations

import math
from collections.abc import Sequence
from itertools import pairwise
from typing import Any

FRAME_120_MS = 1000 / 120
NEAR_FRAME_MS = 1.0


def quantile(values: Sequence[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return math.nan
    position = fraction * (len(ordered) - 1)
    low, high = math.floor(position), math.ceil(position)
    return ordered[low] + (ordered[high] - ordered[low]) * (position - low)


def mark(report: dict[str, Any], name: str) -> float | None:
    return next(
        (float(at) for label, at in report.get("marks", []) if label == name), None
    )


def idle_rows(report: dict[str, Any]) -> list[Sequence[float]]:
    start, end = mark(report, "idle-start"), mark(report, "idle-end")
    if start is None or end is None:
        return []
    return [row for row in report.get("frames", []) if start <= row[1] < end]


def spread(values: Sequence[float]) -> dict[str, float | int]:
    if not values:
        return {"count": 0}
    return {
        "count": len(values),
        "median": quantile(values, 0.5),
        "p95": quantile(values, 0.95),
        "max": max(values),
    }


def callback_timing(report: dict[str, Any]) -> dict[str, Any]:
    rows = idle_rows(report)
    gaps = [b[1] - a[1] for a, b in pairwise(rows)]
    near = sum(abs(gap - FRAME_120_MS) <= NEAR_FRAME_MS for gap in gaps)
    return {
        "interval": {
            **spread(gaps),
            "near_120hz": near / len(gaps) if gaps else math.nan,
        },
        "lateness": spread([row[1] - row[0] for row in rows]),
    }
