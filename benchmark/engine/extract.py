from __future__ import annotations

import bisect
import itertools
import statistics
from collections import Counter
from collections.abc import Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any, Final

from benchmark.engine.report_paths import KeyPath, stable_differences, value_at
from benchmark.engine.scoring import REFERENCE, percentile

NEAR_FRAME_MS: Final = 1.0
BURST_GAP_MS: Final = 150.0
BURST_MIN_EVENTS: Final = 3
HELD_BUTTONS: Final = 1
HELD_PRESSURE: Final = 0.5
RAW_GAP_FRAMES: Final = 2
TELLS_STATIC: Final = "tells"
TELLS_DYNAMIC: Final = "tells-dynamic"
DETECT: Final = "detect"
SEC_FETCH_HEADERS: Final = (
    "sec-fetch-site",
    "sec-fetch-mode",
    "sec-fetch-user",
    "sec-fetch-dest",
)
IDENTITY_PATHS: Final[Mapping[str, tuple[KeyPath, ...]]] = {
    TELLS_STATIC: (
        ("screen",),
        ("window",),
        ("media", "(color-gamut: p3)"),
        ("media", "(dynamic-range: high)"),
        ("media", "(video-dynamic-range: high)"),
        ("media", "(min-resolution: 2dppx)"),
        ("timeZone",),
        ("locale",),
        ("languages",),
    ),
    DETECT: (
        ("screen",),
        ("media", "(color-gamut: p3)"),
        ("media", "(dynamic-range: high)"),
        ("media", "(color: 8)"),
        ("media", "(color: 10)"),
        ("intl",),
        ("timezoneOffset",),
        ("navigator", "language"),
        ("navigator", "languages"),
    ),
}
ENGINE_NORMAL_PATHS: Final[Mapping[str, tuple[KeyPath, ...]]] = {
    TELLS_STATIC: (("firstScriptMs",), ("timing",)),
    DETECT: (("rafMedianMs",),),
}
EME_PATHS: Final[Mapping[str, tuple[KeyPath, ...]]] = {DETECT: (("eme",),)}
COLD_LAUNCH_PATHS: Final[Mapping[str, tuple[KeyPath, ...]]] = {DETECT: (("voices",),)}
OPENING_PATHS: Final[Mapping[str, tuple[KeyPath, ...]]] = {
    TELLS_STATIC: (("historyLength",), ("navigationActivation",)),
}
TYPED_INTO_NEW_TAB: Final[Mapping[str, object]] = {
    "historyLength": 2,
    "navigationActivation": "push",
}


def intervals(times: Sequence[float]) -> list[float]:
    return [b - a for a, b in itertools.pairwise(times)]


def mark_time(
    marks: Sequence[Sequence[Any]], name: str, last: bool = False
) -> float | None:
    found = [float(at) for label, at in marks if label == name]
    if not found:
        return None
    return found[-1] if last else found[0]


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


def moves_per_frame(
    frame_dispatch: Sequence[float], move_dispatch: Sequence[float]
) -> Counter[int]:
    bounds = sorted(frame_dispatch)
    if not bounds or not move_dispatch:
        return Counter()
    buckets: Counter[int] = Counter(
        bisect.bisect_right(bounds, at) for at in move_dispatch
    )
    first = bisect.bisect_right(bounds, min(move_dispatch))
    last = bisect.bisect_right(bounds, max(move_dispatch))
    return Counter(buckets.get(index, 0) for index in range(first, last + 1))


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


def cadence_metrics(report: Mapping[str, Any], refresh_rate: int) -> dict[str, float]:
    period = 1000 / refresh_rate
    marks = report.get("marks", [])
    metrics: dict[str, float] = {}
    idle_start, idle_end = mark_time(marks, "idle-start"), mark_time(marks, "idle-end")
    if idle_start is not None and idle_end is not None:
        idle = intervals(
            [
                row[0]
                for row in report.get("frames", [])
                if idle_start <= row[0] < idle_end
            ]
        )
        if idle:
            metrics |= {
                "cadence_idle_raf_p50": percentile(idle, 0.5),
                "cadence_idle_raf_p95": percentile(idle, 0.95),
                "cadence_idle_raf_near": sum(
                    abs(gap - period) <= NEAR_FRAME_MS for gap in idle
                )
                / len(idle),
                "cadence_idle_raf_jitter": statistics.pstdev(idle),
            }
    timeouts = report.get("timeouts", [])
    if timeouts:
        metrics["cadence_timer_p50"] = percentile(timeouts, 0.5)
    moves = [row for row in report.get("moves", []) if row[3]]
    raws = [row for row in report.get("raws", []) if row[2]]
    if not moves:
        return metrics
    move_dispatch = [row[1] for row in moves]
    coalesced = [row[2] for row in moves]
    shares = moves_per_frame_in_bursts(
        [row[1] for row in report.get("frames", [])],
        move_dispatch,
        bursts([row[1] for row in raws] + move_dispatch),
    )
    total = sum(shares.values())
    metrics |= {
        "cadence_pointermove": float(len(moves)),
        "cadence_coalesced_samples": float(sum(coalesced)),
        "cadence_coalesced_over_one": sum(c > 1 for c in coalesced) / len(coalesced),
        "cadence_one_move_frames": shares.get(1, 0) / total if total else 0.0,
    }
    raw_gaps = intervals([row[0] for row in raws])
    if raw_gaps:
        metrics["cadence_rawupdate_gap_p95"] = percentile(raw_gaps, 0.95)
    first = min([row[0] for row in moves] + [row[0] for row in raws])
    last_up = mark_time(marks, "pointerup", last=True)
    if last_up is not None:
        metrics["cadence_plan_span"] = last_up - first
    return metrics


@dataclass(frozen=True)
class Clicks:
    latencies_ms: tuple[float, ...]
    unseen: int


def click_latencies(
    downs: Sequence[tuple[float, bool]], frames: Sequence[tuple[float, bool]]
) -> Clicks:
    arrivals = sorted(frames)
    latencies: list[float] = []
    unseen = 0
    for down_at, lit in sorted(downs):
        shown = next(
            (at for at, frame_lit in arrivals if at >= down_at and frame_lit == lit),
            None,
        )
        if shown is None:
            unseen += 1
        else:
            latencies.append(shown - down_at)
    return Clicks(tuple(latencies), unseen)


def frames_per_second(arrivals: Sequence[float]) -> float:
    ordered = sorted(arrivals)
    if len(ordered) < 2 or ordered[-1] <= ordered[0]:
        return 0.0
    return (len(ordered) - 1) / ((ordered[-1] - ordered[0]) / 1000)


def page_frame_rate(
    counts: Sequence[tuple[float, float]], start_ms: float, end_ms: float
) -> float | None:
    inside = sorted((at, count) for at, count in counts if start_ms <= at <= end_ms)
    if len(inside) < 2 or inside[-1][0] <= inside[0][0]:
        return None
    (first_at, first), (last_at, last) = inside[0], inside[-1]
    return (last - first) / ((last_at - first_at) / 1000)


def without(report: Any, paths: Sequence[KeyPath]) -> Any:
    if not isinstance(report, dict):
        return report
    kept: dict[str, Any] = {}
    for key, value in report.items():
        if (key,) in paths:
            continue
        nested = [path[1:] for path in paths if len(path) > 1 and path[0] == key]
        kept[key] = without(value, nested) if nested else value
    return kept


def excluded_paths(fixture: str, *, engine_normal: bool = True) -> tuple[KeyPath, ...]:
    return (
        *IDENTITY_PATHS.get(fixture, ()),
        *(ENGINE_NORMAL_PATHS.get(fixture, ()) if engine_normal else ()),
        *EME_PATHS.get(fixture, ()),
        *COLD_LAUNCH_PATHS.get(fixture, ()),
        *OPENING_PATHS.get(fixture, ()),
    )


def static_tells(
    driven: Sequence[Any], reference: Sequence[Any], fixture: str
) -> dict[str, list[Any]]:
    paths = excluded_paths(fixture)
    left = [without(report, paths) for report in driven]
    right = [without(report, paths) for report in reference]
    return {
        f"{fixture}:{'.'.join(path)}": [
            value_at(left[0], path),
            value_at(right[0], path),
        ]
        for path in stable_differences(left, right)
    }


def sec_fetch(headers: Mapping[str, str]) -> list[str]:
    lowered = {name.lower(): value for name, value in headers.items()}
    return [lowered.get(name, "-") for name in SEC_FETCH_HEADERS]


def trusted_presses(dynamic: Mapping[str, Any]) -> list[Mapping[str, Any]]:
    return [
        event
        for event in dynamic.get("events", ())
        if event.get("type") == "pointerdown" and event.get("trusted")
    ]


def raw_gap_p95(dynamic: Mapping[str, Any]) -> float | None:
    raws = [
        float(event["t"])
        for event in dynamic.get("events", ())
        if event.get("type") == "pointerrawupdate" and event.get("trusted")
    ]
    gaps = [
        gap
        for start, end in bursts(raws)
        for gap in intervals([at for at in raws if start <= at <= end])
    ]
    return percentile(gaps, 0.95) if gaps else None


def expectation_failures(
    dynamic: Mapping[str, Any],
    reference: Mapping[str, Any],
    document_headers: Mapping[str, str],
    reference_headers: Mapping[str, str],
    refresh_rate: int,
) -> dict[str, Any]:
    failures: dict[str, Any] = {}
    presses = trusted_presses(dynamic)
    pressed = sorted({(e.get("buttons"), e.get("pressure")) for e in presses}, key=str)
    if pressed != [(HELD_BUTTONS, HELD_PRESSURE)]:
        failures["input.press"] = pressed or "no trusted pointerdown"
    untrusted = sorted(
        {e["type"] for e in dynamic.get("events", ()) if not e.get("trusted")}
    )
    if untrusted:
        failures["input.untrusted"] = untrusted
    gap = raw_gap_p95(dynamic)
    if gap is not None and gap > RAW_GAP_FRAMES * 1000 / refresh_rate:
        failures["input.rawupdate_gap_p95"] = round(gap, 1)
    if dynamic.get("addedGlobals"):
        failures["page.added_globals"] = dynamic["addedGlobals"]
    if dynamic.get("documentAttrs") != reference.get("documentAttrs"):
        failures["page.document_attrs"] = dynamic.get("documentAttrs")
    if dynamic.get("stackHitCount", 0) > reference.get("stackHitCount", 0):
        failures["page.foreign_stack"] = [
            hit.get("foreign", [])[:1] for hit in dynamic.get("stackHits", ())[:3]
        ]
    kinds = sorted({hit["kind"] for hit in dynamic.get("inspectorHits", ())})
    reference_kinds = sorted(
        {hit["kind"] for hit in reference.get("inspectorHits", ())}
    )
    if kinds != reference_kinds:
        failures["page.inspector"] = kinds
    if dynamic.get("debuggerPauses"):
        failures["page.debugger"] = len(dynamic["debuggerPauses"])
    if sec_fetch(document_headers) != sec_fetch(reference_headers):
        failures["navigation.sec_fetch"] = sec_fetch(document_headers)
    return failures


def opening_failures(static: Mapping[str, Any]) -> dict[str, Any]:
    return {
        f"navigation.{name}": static.get(name)
        for name, expected in TYPED_INTO_NEW_TAB.items()
        if static.get(name) != expected
    }


@dataclass
class TellRuns:
    static: list[Any] = field(default_factory=list)
    dynamic: list[Any] = field(default_factory=list)
    detect: list[Any] = field(default_factory=list)
    headers: list[dict[str, str]] = field(default_factory=list)


@dataclass(frozen=True)
class Tells:
    probes: dict[str, Any]
    intermittent: dict[str, Any]
    consistency: tuple[str, ...]

    @property
    def count(self) -> int:
        return len(self.probes) + len(self.consistency)

    def record(self) -> dict[str, Any]:
        return {
            "count": self.count,
            "probes": self.probes,
            "intermittent": self.intermittent,
            "consistency": list(self.consistency),
        }


def tells(
    driven: TellRuns,
    reference: TellRuns,
    refresh_rate: int,
    consistency_failures: Sequence[str] = (),
) -> Tells:
    probes = {
        **static_tells(driven.static, reference.static, TELLS_STATIC),
        **static_tells(driven.detect, reference.detect, DETECT),
    }
    reference_dynamic = reference.dynamic[0] if reference.dynamic else {}
    reference_headers = reference.headers[0] if reference.headers else {}
    runs = [
        expectation_failures(
            dynamic, reference_dynamic, headers, reference_headers, refresh_rate
        )
        | opening_failures(static)
        for dynamic, headers, static in zip(
            driven.dynamic, driven.headers, driven.static, strict=True
        )
    ]
    names = Counter(name for run in runs for name in run)
    intermittent: dict[str, Any] = {}
    for name, seen in names.items():
        values = [run[name] for run in runs if name in run]
        if seen == len(runs):
            probes[name] = values[0]
        else:
            intermittent[name] = f"{seen} of {len(runs)} runs: {values[0]}"
    return Tells(probes, intermittent, tuple(consistency_failures))


def recounted(results: Mapping[str, Any]) -> dict[str, Any]:
    found = dict(results.get("tells", {}))
    runs = found.get("runs", {})
    if REFERENCE not in runs:
        return found
    reference = TellRuns(**runs[REFERENCE])
    refresh_rate = int(results.get("identity", {}).get("refresh_rate", 120))
    for role, measured in runs.items():
        if role == REFERENCE or role not in found:
            continue
        found[role] = tells(
            TellRuns(**measured),
            reference,
            refresh_rate,
            found[role].get("consistency", ()),
        ).record()
    return found
