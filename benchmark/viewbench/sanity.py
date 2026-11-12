from __future__ import annotations

import bisect
from collections.abc import Iterable, Mapping, Sequence
from typing import Any, Final

from benchmark.viewbench.metrics import summary

RAF_FLOOR_HZ: Final = 50.0
RAF_FLOOR_SHARE: Final = 0.10
DRIVER_SHARE: Final = 0.9


def raf_rates(samples: Iterable[Mapping[str, Any]]) -> list[float]:
    return [
        float(sample["n"]) * 1000 / float(sample["ms"])
        for sample in samples
        if sample.get("visibility", "visible") == "visible"
        and float(sample.get("ms") or 0) >= 250
    ]


def frame_rate(rates: Sequence[float]) -> dict[str, Any]:
    if not rates:
        return {"hz": summary([]), "below_floor_share": None, "held": None}
    below = sum(rate < RAF_FLOOR_HZ for rate in rates) / len(rates)
    ordered = sorted(rates)
    return {
        "hz": summary(rates),
        "p05_hz": round(ordered[int(0.05 * (len(ordered) - 1))], 1),
        "below_floor_share": round(below, 3),
        "held": below <= RAF_FLOOR_SHARE,
    }


def achieved_hz(times: Sequence[float]) -> float | None:
    if len(times) < 3 or times[-1] <= times[0]:
        return None
    return (len(times) - 1) * 1000 / (times[-1] - times[0])


def driver(dispatches: Iterable[Mapping[str, Any]]) -> dict[str, Any]:
    kinds: dict[str, list[Mapping[str, Any]]] = {}
    for dispatch in dispatches:
        kinds.setdefault(str(dispatch["kind"]), []).append(dispatch)
    out: dict[str, Any] = {}
    for kind, runs in sorted(kinds.items()):
        requested = max(float(run["requested_hz"]) for run in runs)
        rates = [achieved_hz(run["t"]) for run in runs if len(run["t"]) >= 3]
        achieved = summary(rates)
        p50 = achieved["p50"]
        out[kind] = {
            "requested_hz": round(requested, 1),
            "achieved_hz": achieved,
            "held": None if p50 is None else p50 >= DRIVER_SHARE * requested,
        }
    return out


def check(
    recording: Mapping[str, Sequence[Mapping[str, Any]]],
    page: Sequence[Mapping[str, Any]],
) -> dict[str, Any]:
    viewer = frame_rate(raf_rates(recording.get("raf", [])))
    fixture = frame_rate(raf_rates(entry for entry in page if entry.get("k") == "raf"))
    drivers = driver(recording.get("dispatches", []))
    reasons: list[str] = []
    for name, rate in (("viewer page", viewer), ("fixture page", fixture)):
        if rate["held"] is False:
            reasons.append(
                f"the {name} ran requestAnimationFrame below {RAF_FLOOR_HZ:g} Hz in {rate['below_floor_share']:.0%} of half-second windows"
            )
    for kind, rate in drivers.items():
        if rate["held"] is False:
            reasons.append(
                f"the driver sent {kind} at {rate['achieved_hz']['p50']} Hz of the {rate['requested_hz']} Hz requested"
            )
    return {
        "driver": drivers,
        "viewer_raf": viewer,
        "fixture_raf": fixture,
        "floor_hz": RAF_FLOOR_HZ,
        "floor_share": RAF_FLOOR_SHARE,
        "driver_share": DRIVER_SHARE,
        "flagged": bool(reasons),
        "reasons": reasons,
    }


def media_rate(
    series: Sequence[Mapping[str, Any]], start: float, end: float, kind: str
) -> float | None:
    times = [float(line["t"]) for line in series]
    low = bisect.bisect_left(times, start)
    high = bisect.bisect_right(times, end) - 1
    if low >= len(series) or high <= low:
        return None

    def count(line: Mapping[str, Any]) -> int:
        return sum(
            int(value)
            for key, value in (line.get("media") or {}).items()
            if key.endswith(kind)
        )

    span = times[high] - times[low]
    return round((count(series[high]) - count(series[low])) * 1000 / span, 1)
