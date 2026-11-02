from __future__ import annotations

import itertools
import math
from collections import Counter
from collections.abc import Mapping, Sequence
from typing import Any, Final

IDLE_SECONDS: Final = 2.0
MOVES: Final = 60
MOVE_INTERVAL_SECONDS: Final = 0.008
FRAME_TOLERANCE_MS: Final = 1.0
FRAME_SHARE: Final = 0.95
MINIMUM_IDLE_FRAMES: Final = 10
HELD_BUTTONS: Final = 1
HELD_PRESSURE: Final = 0.5
OFFSET_TOLERANCE: Final = 0.01
CHROME_TOLERANCE: Final = 1.0
DUMP_EVENT: Final = "live-web-device-dump"
PRESS_PHASE_EVENT: Final = "live-web-device-presses"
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


def frame_problems(intervals: Sequence[float], refresh_rate: int) -> list[str]:
    period = 1000 / refresh_rate
    if len(intervals) < MINIMUM_IDLE_FRAMES:
        return [f"{len(intervals)} idle rAF intervals"]
    deviations = sorted(abs(interval - period) for interval in intervals)
    worst = deviations[math.ceil(len(deviations) * FRAME_SHARE) - 1]
    if worst > FRAME_TOLERANCE_MS:
        return [
            (
                f"{FRAME_SHARE:.0%} of idle rAF intervals lie within {worst:.2f} ms"
                f" of {period:.2f} ms"
            )
        ]
    return []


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
