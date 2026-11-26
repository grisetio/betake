from __future__ import annotations

import itertools
import math
import statistics
from collections import Counter
from collections.abc import Iterable, Mapping, Sequence
from dataclasses import dataclass
from typing import Any, Final

IDLE_SECONDS: Final = 10.0
MOVES: Final = 60
MOVE_INTERVAL_SECONDS: Final = 0.008
SETTLE_SECONDS: Final = 0.5
MOVE_POINTS: Final = tuple(
    (120 + 7 * index, 300 + 3 * (index % 20)) for index in range(MOVES)
)
PRESS_FROM: Final = (400, 400)
PRESS_TO: Final = (430, 410)
MINIMUM_IDLE_FRAMES: Final = 500
FRAME_MEDIAN_TOLERANCE_MS: Final = 0.05
OFF_GRID_MS: Final = 0.4
EARLIEST_FRAME_MS: Final = 1.2
STRAY_FRAME_LIMIT: Final = 0.01
GRID_DRIFT_LIMIT_MS: Final = 0.5
DRIFT_SPAN: Final = 0.2
SHORT_QUANTILE: Final = 0.05
LONG_QUANTILE: Final = 0.95
HELD_BUTTONS: Final = 1
HELD_PRESSURE: Final = 0.5
OFFSET_TOLERANCE: Final = 0.01
CHROME_TOLERANCE: Final = 1.0
DUMP_EVENT: Final = "betake-device-dump"
PRESS_PHASE_EVENT: Final = "betake-device-presses"
CAPTURED_QUERIES: Final = ("(dynamic-range: high)", "(video-dynamic-range: high)")

PAGE: Final = (
    "<!doctype html><title>device</title>"
    '<body style="margin:0;height:2000px"><script>(() => {'
    "const log = { frames: [], events: [], phase: 'moves' };"
    "let frame = 0;"
    "const tick = (at) => { frame += 1; log.frames.push(at);"
    " requestAnimationFrame(tick); };"
    "requestAnimationFrame(tick);"
    "for (const type of ['pointermove', 'pointerdown', 'pointerup']) {"
    " addEventListener(type, (event) => log.events.push({ type, frame,"
    " phase: log.phase, at: event.timeStamp,"
    " offsetX: event.screenX - event.clientX,"
    " offsetY: event.screenY - event.clientY,"
    " buttons: event.buttons, pressure: event.pressure,"
    " coalesced: event.getCoalescedEvents ? event.getCoalescedEvents().length : 0"
    " }), { capture: true, passive: true }); }"
    f"document.addEventListener('{PRESS_PHASE_EVENT}', () => {{"
    " log.phase = 'presses'; });"
    "const matches = (query) => matchMedia(query).matches;"
    f"document.addEventListener('{DUMP_EVENT}', () => {{"
    " const ratio = devicePixelRatio;"
    " document.documentElement.dataset.device = JSON.stringify({ ...log,"
    " now: performance.now(),"
    " screen: { width: screen.width, height: screen.height,"
    " availLeft: screen.availLeft, availTop: screen.availTop,"
    " availWidth: screen.availWidth, availHeight: screen.availHeight,"
    " colorDepth: screen.colorDepth, pixelDepth: screen.pixelDepth },"
    " window: { screenX, screenY, outerWidth, outerHeight, innerWidth,"
    " innerHeight, mozInnerScreenX, mozInnerScreenY, devicePixelRatio: ratio },"
    " media: Object.fromEntries(["
    + ", ".join(f"'{query}'" for query in CAPTURED_QUERIES)
    + ", `(resolution: ${ratio}dppx)`,"
    " `(color: ${screen.colorDepth / 3})`].map((query) => [query, matches(query)])),"
    " timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,"
    " languages: [...navigator.languages] }); });"
    "})();</script></body>"
)
DUMP_SCRIPT: Final = (
    "() => { document.dispatchEvent(new Event("
    f"'{DUMP_EVENT}')); return JSON.parse(document.documentElement.dataset.device); }}"
)
PRESS_PHASE_SCRIPT: Final = (
    f"() => {{ document.dispatchEvent(new Event('{PRESS_PHASE_EVENT}')); }}"
)


def idle_intervals(report: Mapping[str, Any], before: float) -> list[float]:
    frames = [at for at in report["frames"] if at <= before]
    return [later - earlier for earlier, later in itertools.pairwise(frames)]


@dataclass(frozen=True)
class Span:
    low: float
    high: float

    def holds(self, value: float) -> bool:
        return self.low <= value <= self.high


@dataclass(frozen=True)
class DisplayFrames:
    early_share: Span
    short_interval_ms: Span
    long_interval_ms: Span
    lag_one: Span


MEASURED_DISPLAY_FRAMES: Final = DisplayFrames(
    early_share=Span(0.06, 0.28),
    short_interval_ms=Span(-1.0, -0.35),
    long_interval_ms=Span(0.35, 1.0),
    lag_one=Span(-0.65, -0.4),
)


def frame_steps(interval: float, period: float) -> int:
    return max(1, round(interval / period))


def grid_offsets(intervals: Iterable[float], period: float) -> list[float]:
    spans = list(intervals)
    frames = itertools.accumulate(
        (frame_steps(span, period) for span in spans), initial=0
    )
    times = itertools.accumulate(spans, initial=0.0)
    residuals = [at - frame * period for at, frame in zip(times, frames, strict=True)]
    grid = statistics.median(residuals)
    return [residual - grid for residual in residuals]


def early_frames(offsets: Sequence[float]) -> int:
    return sum(offset < -OFF_GRID_MS for offset in offsets)


def lag_one(values: Sequence[float]) -> float:
    mean = statistics.fmean(values)
    centred = [value - mean for value in values]
    spread = sum(value * value for value in centred)
    if not spread:
        return 0.0
    return sum(a * b for a, b in itertools.pairwise(centred)) / spread


def quantile(values: Sequence[float], share: float) -> float:
    return sorted(values)[math.ceil(len(values) * share) - 1]


def frame_problems(
    intervals: Sequence[float],
    refresh_rate: int,
    display: DisplayFrames = MEASURED_DISPLAY_FRAMES,
) -> list[str]:
    period = 1000 / refresh_rate
    if len(intervals) < MINIMUM_IDLE_FRAMES:
        return [f"{len(intervals)} idle rAF intervals"]
    problems: list[str] = []
    median = statistics.median(intervals)
    if abs(median - period) > FRAME_MEDIAN_TOLERANCE_MS:
        problems.append(f"idle rAF median {median:.2f} ms, not {period:.2f} ms")
    offsets = grid_offsets(intervals, period)
    span = max(1, int(len(offsets) * DRIFT_SPAN))
    drift = statistics.median(offsets[-span:]) - statistics.median(offsets[:span])
    if abs(drift) > GRID_DRIFT_LIMIT_MS:
        problems.append(f"frames drift {drift:+.2f} ms off the {period:.2f} ms grid")
    early = early_frames(offsets) / len(offsets)
    if not display.early_share.holds(early):
        problems.append(f"{early:.1%} of frames come over {OFF_GRID_MS} ms early")
    stray = sum(
        offset > OFF_GRID_MS or offset < -EARLIEST_FRAME_MS for offset in offsets
    ) / len(offsets)
    if stray > STRAY_FRAME_LIMIT:
        problems.append(
            f"{stray:.1%} of frames come late or over {EARLIEST_FRAME_MS} ms early"
        )
    deviations = [
        interval - frame_steps(interval, period) * period for interval in intervals
    ]
    for name, share, expected in (
        ("short", SHORT_QUANTILE, display.short_interval_ms),
        ("long", LONG_QUANTILE, display.long_interval_ms),
    ):
        found = quantile(deviations, share)
        if not expected.holds(found):
            problems.append(f"{share:.0%} interval deviation {found:+.2f} ms ({name})")
    lag = lag_one(deviations)
    if not display.lag_one.holds(lag):
        problems.append(f"interval lag-1 autocorrelation {lag:.2f}")
    return problems


def _of(report: Mapping[str, Any], phase: str, *types: str) -> list[dict[str, Any]]:
    return [
        event
        for event in report["events"]
        if event["phase"] == phase and event["type"] in types
    ]


def batching_problems(report: Mapping[str, Any], sent: int) -> list[str]:
    moves = _of(report, "moves", "pointermove")
    if not moves:
        return ["no pointermove reached the page"]
    problems: list[str] = []
    worst = max(Counter(event["frame"] for event in moves).values())
    if worst > 1:
        problems.append(f"{worst} pointermove events in one frame")
    delivered = sum(max(1, event["coalesced"]) for event in moves)
    if delivered != sent:
        problems.append(f"{delivered} coalesced moves for {sent} sent")
    return problems


def offset_problems(report: Mapping[str, Any]) -> list[str]:
    window = report["window"]
    inner = (window["mozInnerScreenX"], window["mozInnerScreenY"])
    problems = sorted(
        {
            f"event offset {event['offsetX']}, {event['offsetY']}"
            f" against inner screen {inner[0]}, {inner[1]}"
            for event in report["events"]
            if abs(event["offsetX"] - inner[0]) > OFFSET_TOLERANCE
            or abs(event["offsetY"] - inner[1]) > OFFSET_TOLERANCE
        }
    )
    if not report["events"]:
        problems.append("no pointer event reached the page")
    border = (window["outerWidth"] - window["innerWidth"]) / 2
    chrome = window["outerHeight"] - window["innerHeight"] - border
    if abs(inner[0] - (window["screenX"] + border)) >= CHROME_TOLERANCE:
        problems.append(
            f"inner screen x {inner[0]} against window x {window['screenX']}"
            f" and border {border}"
        )
    if abs(inner[1] - (window["screenY"] + chrome)) >= CHROME_TOLERANCE:
        problems.append(
            f"inner screen y {inner[1]} against window y {window['screenY']}"
            f" and chrome {chrome}"
        )
    return problems


def window_problems(report: Mapping[str, Any]) -> list[str]:
    window = report["window"]
    screen = report["screen"]
    inside = (
        window["screenX"] >= screen["availLeft"]
        and window["screenY"] >= screen["availTop"]
        and window["screenX"] + window["outerWidth"]
        <= screen["availLeft"] + screen["availWidth"]
        and window["screenY"] + window["outerHeight"]
        <= screen["availTop"] + screen["availHeight"]
    )
    if inside:
        return []
    return [
        (
            f"window {window['screenX']}, {window['screenY']}"
            f" {window['outerWidth']}x{window['outerHeight']} leaves the available"
            f" screen {screen['availLeft']}, {screen['availTop']}"
            f" {screen['availWidth']}x{screen['availHeight']}"
        )
    ]


def press_problems(report: Mapping[str, Any]) -> list[str]:
    pressed = _of(report, "presses", "pointerdown") + [
        event
        for event in _of(report, "presses", "pointermove")
        if event["buttons"] != 0
    ]
    released = _of(report, "presses", "pointerup")
    if not pressed or not released:
        return ["no press reached the page"]
    problems = sorted(
        {
            f"{event['type']} reported buttons {event['buttons']}"
            f" pressure {event['pressure']}"
            for event in pressed
            if (event["buttons"], event["pressure"]) != (HELD_BUTTONS, HELD_PRESSURE)
        }
        | {
            f"pointerup reported buttons {event['buttons']}"
            f" pressure {event['pressure']}"
            for event in released
            if (event["buttons"], event["pressure"]) != (0, 0)
        }
    )
    if len(pressed) < 2:
        problems.append("no pointermove while held")
    return problems


def display_problems(
    report: Mapping[str, Any], capture: Mapping[str, Any]
) -> list[str]:
    device = capture["device"]
    captured = device["screen"]
    ratio = device["window"]["devicePixelRatio"]
    expected: dict[str, object] = {
        **{
            f"screen.{name}": value
            for name, value in captured.items()
            if name in report["screen"]
        },
        "window.devicePixelRatio": ratio,
        **{f"media {query}": device["media"][query] for query in CAPTURED_QUERIES},
        f"media (resolution: {ratio}dppx)": True,
        f"media (color: {captured['colorDepth'] // 3})": True,
    }
    presented: dict[str, object] = {
        **{f"screen.{name}": value for name, value in report["screen"].items()},
        "window.devicePixelRatio": report["window"]["devicePixelRatio"],
        **{f"media {query}": value for query, value in report["media"].items()},
    }
    return [
        f"{name} is {presented.get(name)}, the capture says {value}"
        for name, value in expected.items()
        if presented.get(name) != value
    ]


def locale_problems(report: Mapping[str, Any], capture: Mapping[str, Any]) -> list[str]:
    device = capture["device"]
    problems: list[str] = []
    if report["timeZone"] != device["intl"]["timeZone"]:
        problems.append(f"time zone {report['timeZone']}")
    if report["languages"] != device["navigator"]["languages"]:
        problems.append(f"languages {report['languages']}")
    return problems
