from __future__ import annotations

import bisect
import itertools
import math
import statistics
from collections import Counter
from collections.abc import Sequence
from typing import Any

FRAME_120_MS = 1000 / 120
NEAR_FRAME_MS = 1.0
BURST_GAP_MS = 150.0
BURST_MIN_EVENTS = 3


def percentile(values: Sequence[float], fraction: float) -> float:
    ordered = sorted(values)
    if not ordered:
        return math.nan
    position = fraction * (len(ordered) - 1)
    low = math.floor(position)
    high = math.ceil(position)
    return ordered[low] + (ordered[high] - ordered[low]) * (position - low)


def intervals(times: Sequence[float]) -> list[float]:
    return [b - a for a, b in itertools.pairwise(times)]


def interval_stats(times: Sequence[float]) -> dict[str, float | int]:
    gaps = intervals(times)
    if not gaps:
        return {"count": 0}
    return {
        "count": len(gaps),
        "p25": percentile(gaps, 0.25),
        "median": percentile(gaps, 0.5),
        "p75": percentile(gaps, 0.75),
        "p95": percentile(gaps, 0.95),
        "max": max(gaps),
        "jitter": statistics.pstdev(gaps),
        "near_120hz": sum(abs(g - FRAME_120_MS) <= NEAR_FRAME_MS for g in gaps)
        / len(gaps),
    }


def mark_time(marks: Sequence[Sequence[Any]], name: str) -> float | None:
    for label, at in marks:
        if label == name:
            return float(at)
    return None


def window(
    rows: Sequence[Sequence[Any]], start: float, end: float, column: int = 1
) -> list[Sequence[Any]]:
    return [row for row in rows if start <= row[column] < end]


def idle_frames(report: dict[str, Any]) -> list[float]:
    marks = report.get("marks", [])
    start, end = mark_time(marks, "idle-start"), mark_time(marks, "idle-end")
    if start is None or end is None:
        return []
    return [row[0] for row in window(report.get("frames", []), start, end)]


def input_window(
    report: dict[str, Any], tail_ms: float = 300.0
) -> tuple[float, float] | None:
    raws = report.get("raws", [])
    moves = report.get("moves", [])
    stamps = [row[1] for row in raws] + [row[1] for row in moves]
    if not stamps:
        return None
    return min(stamps), max(stamps) + tail_ms


def moves_per_frame(
    frame_dispatch: Sequence[float], move_dispatch: Sequence[float]
) -> Counter[int]:
    bounds = sorted(frame_dispatch)
    buckets: Counter[int] = Counter()
    for at in move_dispatch:
        buckets[bisect.bisect_right(bounds, at)] += 1
    if not bounds:
        return Counter()
    first, last = (
        bisect.bisect_right(bounds, min(move_dispatch, default=0.0)),
        bisect.bisect_right(bounds, max(move_dispatch, default=0.0)),
    )
    return Counter(buckets.get(index, 0) for index in range(first, last + 1))


def bursts(
    times: Sequence[float], gap_ms: float = BURST_GAP_MS
) -> list[tuple[float, float]]:
    spans: list[list[float]] = []
    for at in sorted(times):
        if spans and at - spans[-1][-1] <= gap_ms:
            spans[-1].append(at)
        else:
            spans.append([at])
    return [(span[0], span[-1]) for span in spans if len(span) >= BURST_MIN_EVENTS]


def moves_per_frame_in_bursts(
    frame_dispatch: Sequence[float],
    move_dispatch: Sequence[float],
    spans: Sequence[tuple[float, float]],
) -> Counter[int]:
    total: Counter[int] = Counter()
    for start, end in spans:
        inside = [at for at in move_dispatch if start <= at <= end]
        if inside:
            total.update(moves_per_frame(frame_dispatch, inside))
    return total


def share_table(counter: Counter[int], top: int = 3) -> dict[str, float]:
    total = sum(counter.values())
    if not total:
        return {}
    table = {str(k): counter[k] / total for k in range(top)}
    table[f">={top}"] = sum(v for k, v in counter.items() if k >= top) / total
    return table


def summarise(report: dict[str, Any]) -> dict[str, Any]:
    out: dict[str, Any] = {"idle_raf": interval_stats(idle_frames(report))}
    timeouts = report.get("timeouts", [])
    if timeouts:
        out["timer"] = {
            "count": len(timeouts),
            "median": percentile(timeouts, 0.5),
            "p95": percentile(timeouts, 0.95),
            "max": max(timeouts),
        }
    span = input_window(report)
    if span is None:
        return out
    moves = [row for row in report.get("moves", []) if row[5]]
    raws = report.get("raws", [])
    frames = window(report.get("frames", []), *span)
    move_dispatch = [row[1] for row in moves]
    coalesced = [row[2] for row in moves]
    out["input"] = {
        "pointermove": len(moves),
        "pointerrawupdate": len(raws),
        "raf_during_input": interval_stats([row[0] for row in frames]),
        "rawupdate_spacing": interval_stats([row[0] for row in raws]),
        "pointermove_spacing": interval_stats([row[0] for row in moves]),
        "coalesced_total": sum(coalesced),
        "coalesced_max": max(coalesced, default=0),
        "coalesced_over_one": sum(c > 1 for c in coalesced) / len(coalesced)
        if coalesced
        else math.nan,
        "moves_per_frame": share_table(
            moves_per_frame_in_bursts(
                [row[1] for row in frames],
                move_dispatch,
                bursts([row[1] for row in raws] + move_dispatch),
            )
        ),
    }
    return out
