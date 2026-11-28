from __future__ import annotations

import functools
import json
import os
import plistlib
import statistics
import subprocess
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass, field, replace
from pathlib import Path
from typing import Any

from tests.firefox_host import (
    DISPLAY_COPROCESSORS_COMMAND,
    IOREG,
    displays_asleep,
    read_displays_asleep,
)
from tests.firefox_launch import (
    FIXTURE_DIR,
    LAUNCH_TIMEOUT_SECONDS,
    LOG_TAIL_CHARS,
    LOOPBACK_ONLY_PREFS,
    PROBE_ID,
    PROBE_PREFS,
    FixtureServer,
    RunningBrowser,
    launch_environment,
    launch_prefs,
    pref_line,
    process_group_members,
    run_browser,
    stop_process_group,
    write_probe_xpi,
)
from tests.report_paths import TIMING_KEYS

__all__ = [
    "DISPLAY_COPROCESSORS_COMMAND",
    "FIXTURE_DIR",
    "IOREG",
    "LAUNCH_TIMEOUT_SECONDS",
    "LOG_TAIL_CHARS",
    "LOOPBACK_ONLY_PREFS",
    "PROBE_ID",
    "PROBE_PREFS",
    "FixtureServer",
    "RunningBrowser",
    "displays_asleep",
    "launch_environment",
    "launch_prefs",
    "pref_line",
    "process_group_members",
    "read_displays_asleep",
    "run_browser",
    "stop_process_group",
    "write_probe_xpi",
]

REPOSITORY = Path(__file__).resolve().parent.parent
ENGINE_DIR = REPOSITORY / "engine" / "firefox"
PATCHED_APP_ENV = "BETAKE_FIREFOX_PATCHED_APP"
MOZILLA_APP_ENV = "BETAKE_FIREFOX_MOZILLA_APP"
GPU_PROCESS_PREF = "layers.gpu-process.allow-headless"
DRIVER_GPU_PROCESS: Mapping[str, object] = {GPU_PROCESS_PREF: True}
EARLY_FRAMES_GATE = "MOZ_HEADLESS_VSYNC_EARLY"
DISPLAY_EARLY_FRAMES_GATE = "0.13,0.4,0.9"
HID_SYSTEM_COMMAND = (IOREG, "-a", "-r", "-c", "IOHIDSystem", "-d", "1")
NANOSECONDS_PER_SECOND = 1_000_000_000
ENGINE_BIN_ENV = "BETAKE_ENGINE_BIN"
PATCH_MANIFEST = "betake-patches.json"
MACOS_BUNDLE_SUFFIX = ".app"


def manifest_path(app: Path) -> Path:
    if app.suffix == MACOS_BUNDLE_SUFFIX:
        return app / "Contents" / "Resources" / PATCH_MANIFEST
    return app / PATCH_MANIFEST


def read_manifest(app: Path) -> dict[str, Any]:
    return json.loads(manifest_path(app).read_text())


def series_manifest() -> dict[str, Any]:
    engine = os.environ.get(ENGINE_BIN_ENV)
    command = (
        [engine]
        if engine
        else ["cargo", "run", "--quiet", "--locked", "--bin", "betake-engine", "--"]
    )
    result = subprocess.run(
        [*command, "firefox", "series-manifest"],
        cwd=REPOSITORY,
        capture_output=True,
        text=True,
        check=True,
    )
    return json.loads(result.stdout)


def app_from_environment(name: str) -> Path | None:
    value = os.environ.get(name)
    return Path(value) if value else None


def input_idle_seconds(ioreg_plist: bytes) -> float | None:
    if not ioreg_plist.strip():
        return None
    idle = [
        system["HIDIdleTime"]
        for system in plistlib.loads(ioreg_plist)
        if isinstance(system.get("HIDIdleTime"), int)
    ]
    return min(idle) / NANOSECONDS_PER_SECOND if idle else None


def read_input_idle_seconds() -> float | None:
    completed = subprocess.run(HID_SYSTEM_COMMAND, capture_output=True, check=False)
    if completed.returncode != 0:
        return None
    return input_idle_seconds(completed.stdout)


def segments_from_dragstart(
    log: Sequence[Mapping[str, Any]],
) -> list[list[Mapping[str, Any]]]:
    segments: list[list[Mapping[str, Any]]] = []
    for entry in log:
        if entry["type"] == "dragstart":
            segments.append([])
        if segments:
            segments[-1].append(entry)
    return segments


def held_button_problems(report: Mapping[str, Any]) -> list[str]:
    log = report["page"]["log"]
    downs = [e for e in log if e["type"] == "pointerdown"]
    if not downs:
        return ["no pointerdown reached the page"]
    problems: list[str] = []
    down = downs[0]
    if down["buttons"] != 1 or down["pressure"] != 0.5:
        problems.append(
            f"pointerdown reported buttons {down['buttons']} pressure {down['pressure']}"
        )
    start = log.index(down)
    end = next(
        (i for i in range(start, len(log)) if log[i]["type"] == "pointerup"), len(log)
    )
    held = [e for e in log[start:end] if e["type"] == "pointermove"]
    if not held:
        problems.append("no pointermove while held")
    wrong = [e for e in held if e["buttons"] != 1 or e["pressure"] != 0.5]
    if wrong:
        problems.append(
            f"{len(wrong)} of {len(held)} held moves reported buttons"
            f" {wrong[0]['buttons']} pressure {wrong[0]['pressure']}"
        )
    return problems


def colour_problems(report: Mapping[str, Any]) -> list[str]:
    display = report["page"]["display"]
    problems: list[str] = []
    if display["colorDepth"] != 30:
        problems.append(f"screen.colorDepth is {display['colorDepth']}")
    if display["videoDynamicRangeHigh"] is not True:
        problems.append("(video-dynamic-range: high) does not match")
    if display["dynamicRangeHigh"] is not False:
        problems.append("(dynamic-range: high) matches, which no Firefox build reports")
    return problems


def drag_problems(report: Mapping[str, Any]) -> list[str]:
    segments = segments_from_dragstart(report["page"]["log"])
    if len(segments) != 2:
        return [f"expected 2 drags, saw {len(segments)} dragstart"]
    problems: list[str] = []
    accepted, refused = segments
    drops = [e for e in accepted if e["type"] == "drop" and e["target"] == "accept"]
    if not drops or drops[0].get("data") != "payload":
        problems.append("the accepting target got no drop with the payload")
    accepted_end = next((e for e in accepted if e["type"] == "dragend"), None)
    if accepted_end is None or accepted_end.get("dropEffect") != "move":
        problems.append(
            "the accepted drag ended with dropEffect"
            f" {accepted_end and accepted_end.get('dropEffect')}"
        )
    target_events = [
        e["type"]
        for e in refused
        if e["target"] == "refuse"
        and e["type"] in {"dragenter", "dragover", "dragleave", "drop"}
    ]
    if not target_events or target_events[-1] != "dragleave":
        problems.append(
            f"the refusing target saw {target_events[-3:] or 'no drag events'}"
        )
    return problems


def click_count_problems(report: Mapping[str, Any]) -> list[str]:
    log = report["page"]["log"]
    problems: list[str] = []
    for kind in ("mousedown", "click"):
        details = [e["detail"] for e in log if e["type"] == kind]
        if details != CLICK_COUNT_DETAILS:
            problems.append(f"{kind} details {details}")
    double = [e for e in log if e["type"] == "dblclick"]
    if [(e["trusted"], e["detail"]) for e in double] != [(True, 2)]:
        problems.append(
            f"dblclick events {[(e['trusted'], e['detail']) for e in double]}"
        )
    return problems


def double_clicks(report: Mapping[str, Any]) -> list[Mapping[str, Any]]:
    return [e for e in report["page"]["log"] if e["type"] == "dblclick"]


def frame_capture_problems(
    report: Mapping[str, Any], *, gpu_process: bool = False
) -> list[str]:
    capture = report.get("capture")
    if capture is None:
        return ["no capture report"]
    if "error" in capture:
        return [f"capture failed: {capture['error']}"]
    problems: list[str] = []
    if capture["gpuProcess"] != gpu_process:
        problems.append(f"GPU process running: {capture['gpuProcess']}")
    if capture["frame"] != capture["box"]:
        problems.append(f"frame {capture['frame']} for a {capture['box']} box")
    for name, expected in CAPTURE_COLOURS.items():
        pixel = capture["pixels"][name]
        if max(abs(a - b) for a, b in zip(pixel, expected, strict=True)) > (
            CAPTURE_COLOUR_TOLERANCE
        ):
            problems.append(f"{name} pixel {pixel}, expected {list(expected)}")
    return problems


def still_problems(encode: Mapping[str, Any]) -> list[str]:
    still = encode.get("still")
    if still is None:
        return ["no still after the page settled"]
    problems: list[str] = []
    if still["reference"]["differing"]:
        problems.append(
            f"still differs from drawSnapshot in {still['reference']['differing']}"
            f" pixels, by up to {still['reference']['largest']}"
        )
    if still["pattern"] != {"checked": ENCODED_PATTERN_PIXELS, "differing": 0}:
        problems.append(f"still pattern {still['pattern']}")
    if still["bitmap"] != still["rect"][2:]:
        problems.append(f"still PNG {still['bitmap']} for a {still['rect']} rect")
    for name, colour in still["flat"].items():
        if colour["pixel"] != colour["expected"]:
            problems.append(f"still {name} {colour['pixel']}, not {colour['expected']}")
    return problems


def encoded_problems(
    report: Mapping[str, Any], *, gpu_process: bool = False
) -> list[str]:
    encode = report.get("encode")
    if encode is None:
        return ["no encode report"]
    if "error" in encode:
        return [f"encoding failed: {encode['error']}"]
    problems = still_problems(encode)
    if encode["gpuProcess"] != gpu_process:
        problems.append(f"GPU process running: {encode['gpuProcess']}")
    interval_ms = 1000 / ENCODED_REFRESH_RATE + ENCODED_TIMING_SLACK_MS
    units = encode["units"]
    if not encode["firstKey"] or not encode["parameterSets"]:
        problems.append("a key unit lacks its leading SPS and PPS, or comes late")
    if not encode["timestampsIncrease"]:
        problems.append("unit timestamps do not increase")
    if encode["sizes"] != [f"{encode['frame'][0] & ~1}x{encode['frame'][1] & ~1}"]:
        problems.append(f"unit sizes {encode['sizes']} for frame {encode['frame']}")
    if any(not constrained_baseline(profile) for profile in encode["profiles"]):
        problems.append(f"profiles {encode['profiles']} are not Constrained Baseline")
    still = encode.get("still")
    if still is not None and units and still["composite"] != units[-1]["composite"]:
        problems.append(
            f"still composite {still['composite']}, last unit {units[-1]['composite']}"
        )
    decode = encode["decode"]
    if "error" in decode or decode["failure"] or decode["output"] != decode["fed"]:
        problems.append(f"decoding {decode}")
    else:
        if decode["againstStill"]["psnr"] is not None and (
            decode["againstStill"]["psnr"] < ENCODED_MINIMUM_PSNR
        ):
            problems.append(
                f"decoded frame against the still: {decode['againstStill']}"
            )
        for name, colour in decode["flat"].items():
            if max(
                abs(a - b)
                for a, b in zip(colour["pixel"], colour["expected"], strict=True)
            ) > (CAPTURE_COLOUR_TOLERANCE):
                problems.append(
                    f"decoded {name} {colour['pixel']}, not {colour['expected']}"
                )
    key = encode["keyRequest"]
    if key["key"] is None or key["capturedAfterMs"] > interval_ms:
        problems.append(
            f"keyframe request took effect after {key['capturedAfterMs']} ms"
        )
    rate = encode["rateChange"]
    if rate["after"] is None or rate["capturedAfterMs"] > interval_ms:
        problems.append(
            f"bitrate change took effect after {rate['capturedAfterMs']} ms"
        )
    elif rate["after"]["size"] > ENCODED_NEXT_UNIT_DROP * min(rate["before"]) or (
        rate["following"][-1] > ENCODED_SETTLED_DROP * statistics.median(rate["before"])
    ):
        problems.append(
            f"units after the bitrate drop are {rate['following']} bytes,"
            f" before {rate['before']}"
        )
    if still is not None and not any(
        unit["key"] and unit["composite"] == still["composite"]
        for unit in encode["reencoded"]
    ):
        problems.append(f"no key re-encode of composite {still['composite']}")
    return problems


def lossless_problems(report: Mapping[str, Any]) -> list[str]:
    encode = report.get("encode")
    if encode is None:
        return ["no encode report"]
    if "error" in encode:
        return [f"encoding failed: {encode['error']}"]
    problems = still_problems(encode)
    if "units" in encode:
        problems.append("the lossless preset sent video units")
    if not any(still["at"] < encode["settledAt"] for still in encode["stills"]):
        problems.append("no still while the page kept changing")
    if encode["late"]:
        problems.append(f"{encode['late']} messages after the page settled")
    return problems


def constrained_baseline(profile: str) -> bool:
    return profile[:2] == "42" and bool(int(profile[2:4], 16) & 0x40)


def cadence_problems(report: Mapping[str, Any]) -> list[str]:
    idle = report["page"]["idleFrames"]
    moves = sum(
        entry["coalesced"]
        for entry in report["page"]["log"]
        if entry["type"] == "pointermove"
    )
    problems: list[str] = []
    if not idle:
        problems.append("no idle rAF interval")
    else:
        median = statistics.median(idle)
        share = sum(
            abs(interval - CADENCE_INTERVAL_MS) <= CADENCE_INTERVAL_TOLERANCE_MS
            for interval in idle
        ) / len(idle)
        if abs(median - CADENCE_INTERVAL_MS) > CADENCE_MEDIAN_TOLERANCE_MS:
            problems.append(f"idle rAF median {median:.2f} ms")
        if share < CADENCE_MINIMUM_SHARE:
            problems.append(
                f"{share:.0%} of {len(idle)} idle rAF intervals within"
                f" {CADENCE_INTERVAL_TOLERANCE_MS} ms of {CADENCE_INTERVAL_MS:.2f} ms"
            )
        short = sum(
            interval < CADENCE_INTERVAL_MS - CADENCE_EARLY_MS for interval in idle
        )
        if short < CADENCE_MINIMUM_SHORT:
            problems.append(
                f"{short} idle rAF intervals over {CADENCE_EARLY_MS} ms short"
            )
    if moves != CADENCE_MOVES:
        problems.append(f"{moves} coalesced pointer moves for {CADENCE_MOVES} moves")
    return problems


CLICK_COUNT_INTERVAL_MS = 500
DEVICE_PIXELS_PREF = "layout.css.devPixelsPerPx"
ENCODED_PAGE = "encoded.html"
ENCODED_RATIO = 2
ENCODED_REFRESH_RATE = 60
ENCODED_PATTERN_PIXELS = 256 * 128
ENCODED_MINIMUM_PSNR = 30.0
ENCODED_NEXT_UNIT_DROP = 0.9
ENCODED_TIMING_SLACK_MS = 2.0
ENCODED_SETTLED_DROP = 0.5
ENCODED_PLAN: Mapping[str, object] = {
    "codec": "h264",
    "stills": True,
    "profile": "constrained-baseline",
    "bitrate": 20_000_000,
    "lowBitrate": 300_000,
    "warmupMs": 300,
    "keyAtMs": 800,
    "rateAtMs": 1300,
    "durationMs": 1500,
}
LOSSLESS_PLAN: Mapping[str, object] = {
    "codec": "png",
    "stills": True,
    "warmupMs": 0,
    "durationMs": 1500,
}
CLICK_COUNT_DETAILS = [1, 2, 1, 1, 1, 1]
CAPTURE_COLOURS: dict[str, tuple[int, int, int]] = {
    "source": (0x99, 0xCC, 0xFF),
    "accept": (0x99, 0xFF, 0x99),
    "page": (0xFF, 0xFF, 0xFF),
}
CAPTURE_COLOUR_TOLERANCE = 16
CADENCE_MOVES = 71
CADENCE_INTERVAL_MS = 1000 / 120
CADENCE_MEDIAN_TOLERANCE_MS = 0.2
CADENCE_INTERVAL_TOLERANCE_MS = 1.0
CADENCE_MINIMUM_SHARE = 0.9
CADENCE_EARLY_MS = 0.4
CADENCE_MINIMUM_SHORT = 3
CADENCE_RATE_VARIABLES = {"MOZ_HEADLESS_REFRESH_RATE": "120"}
STOCK_CADENCE_FOLLOWS_THE_DISPLAY = (
    "a display is awake or its state is unknown, and stock headless Firefox"
    " then takes vsync from it, so it may reach the patched cadence"
)


def held_button_steps() -> list[dict[str, object]]:
    steps: list[dict[str, object]] = [
        {"type": "move", "x": 100, "y": 450, "delayMs": 30},
        {"type": "down", "x": 100, "y": 450, "delayMs": 30},
    ]
    steps += [
        {"type": "move", "x": 100 + 8 * i, "y": 450 + 2 * i, "delayMs": 16}
        for i in range(1, 11)
    ]
    steps.append({"type": "up", "x": 180, "y": 470, "delayMs": 16})
    return steps


def drag_to(x: int, y: int, pause_ms: int) -> list[dict[str, object]]:
    start_x, start_y = 100, 70
    steps: list[dict[str, object]] = [
        {"type": "move", "x": start_x, "y": start_y, "delayMs": pause_ms},
        {"type": "down", "x": start_x, "y": start_y, "delayMs": 30},
    ]
    count = 20
    steps += [
        {
            "type": "move",
            "x": start_x + (x - start_x) * i // count,
            "y": start_y + (y - start_y) * i // count,
            "delayMs": 16,
        }
        for i in range(1, count + 1)
    ]
    steps.append({"type": "up", "x": x, "y": y, "delayMs": 30})
    return steps


def drag_steps() -> list[dict[str, object]]:
    return drag_to(400, 100, 30) + drag_to(400, 300, 800)


def press_at(x: int, y: int, pause_ms: int) -> list[dict[str, object]]:
    return [
        {"type": "down", "x": x, "y": y, "delayMs": pause_ms},
        {"type": "up", "x": x, "y": y, "delayMs": 30},
    ]


def click_count_steps() -> list[dict[str, object]]:
    settle = CLICK_COUNT_INTERVAL_MS + 300
    return [
        {"type": "move", "x": 100, "y": 450, "delayMs": 30},
        *press_at(100, 450, 30),
        *press_at(100, 450, 120),
        {"type": "move", "x": 300, "y": 450, "delayMs": settle},
        *press_at(300, 450, 30),
        *press_at(300, 450, 670),
        {"type": "move", "x": 500, "y": 450, "delayMs": settle},
        *press_at(500, 450, 30),
        {"type": "move", "x": 510, "y": 450, "delayMs": 60},
        *press_at(510, 450, 60),
    ]


def cadence_steps() -> list[dict[str, object]]:
    return [
        {"type": "move", "x": 60 + 8 * i, "y": 420 + (i % 20) * 4, "delayMs": 8}
        for i in range(CADENCE_MOVES)
    ]


@dataclass(frozen=True)
class Behaviour:
    patch_number: str
    variables: Mapping[str, str]
    steps: Callable[[], list[dict[str, object]]]
    problems: Callable[[Mapping[str, Any]], list[str]]
    stock_follows_the_display: bool = False
    capture: bool = False
    prefs: Mapping[str, object] = field(default_factory=dict)
    page: str = "input.html"
    wait_for: str = "page"
    probe: Mapping[str, object] = field(default_factory=dict)

    def report(self, app: Path, *, enabled: bool) -> dict[str, Any]:
        result = run_browser(
            app,
            variables=self.variables if enabled else {},
            page=self.page,
            wait_for=self.wait_for,
            steps=self.steps(),
            capture=self.capture,
            prefs=self.prefs,
            probe=self.probe,
        )
        if "error" in result.reports.get("driver", {}):
            raise AssertionError(f"probe failed: {result.reports['driver']['error']}")
        return result.reports

    def run(self, app: Path, *, enabled: bool) -> list[str]:
        return self.problems(self.report(app, enabled=enabled))


CADENCE_BEHAVIOUR = Behaviour(
    "0004",
    {**CADENCE_RATE_VARIABLES, EARLY_FRAMES_GATE: DISPLAY_EARLY_FRAMES_GATE},
    cadence_steps,
    cadence_problems,
    stock_follows_the_display=True,
)
CLICK_COUNT_BEHAVIOUR = Behaviour(
    "0005",
    {"MOZ_HEADLESS_CLICK_COUNT": str(CLICK_COUNT_INTERVAL_MS)},
    click_count_steps,
    click_count_problems,
)
FRAME_CAPTURE_BEHAVIOUR = Behaviour(
    "0006",
    {"MOZ_HEADLESS_FRAME_CAPTURE": "1"},
    list,
    frame_capture_problems,
    capture=True,
)
GPU_PROCESS_FRAME_CAPTURE_BEHAVIOUR = replace(
    FRAME_CAPTURE_BEHAVIOUR,
    problems=functools.partial(frame_capture_problems, gpu_process=True),
    prefs=DRIVER_GPU_PROCESS,
)
ENCODED_BEHAVIOUR = Behaviour(
    "0006",
    {
        "MOZ_HEADLESS_FRAME_CAPTURE": "1",
        "MOZ_HEADLESS_REFRESH_RATE": str(ENCODED_REFRESH_RATE),
    },
    list,
    encoded_problems,
    prefs={DEVICE_PIXELS_PREF: str(ENCODED_RATIO)},
    page=ENCODED_PAGE,
    wait_for="driver",
    probe={"encode": ENCODED_PLAN},
)
GPU_PROCESS_ENCODED_BEHAVIOUR = replace(
    ENCODED_BEHAVIOUR,
    problems=functools.partial(encoded_problems, gpu_process=True),
    prefs={**ENCODED_BEHAVIOUR.prefs, **DRIVER_GPU_PROCESS},
)
LOSSLESS_BEHAVIOUR = replace(
    ENCODED_BEHAVIOUR,
    problems=lossless_problems,
    probe={"encode": LOSSLESS_PLAN},
)
BEHAVIOURS: tuple[Behaviour, ...] = (
    Behaviour(
        "0001",
        {"MOZ_HEADLESS_MOUSE_BUTTONS": "1"},
        held_button_steps,
        held_button_problems,
    ),
    Behaviour(
        "0002",
        {"MOZ_HEADLESS_COLOR_DEPTH": "30", "MOZ_HEADLESS_HDR": "1"},
        list,
        colour_problems,
    ),
    Behaviour("0003", {"MOZ_HEADLESS_DRAG": "1"}, drag_steps, drag_problems),
    CADENCE_BEHAVIOUR,
    CLICK_COUNT_BEHAVIOUR,
    FRAME_CAPTURE_BEHAVIOUR,
    GPU_PROCESS_FRAME_CAPTURE_BEHAVIOUR,
    ENCODED_BEHAVIOUR,
    GPU_PROCESS_ENCODED_BEHAVIOUR,
    LOSSLESS_BEHAVIOUR,
)


SERIAL_BLOCKED_PATCH = "0007"
SERIAL_BLOCKED_VARIABLES = {"MOZ_HEADLESS_SERIAL_BLOCKED": "1"}
SERIAL_LOG_VARIABLES = {"MOZ_LOG": "WebSerial:5"}
SERIAL_BLOCKED_MARKER = "blocked by MOZ_HEADLESS_SERIAL_BLOCKED"
SERIAL_HARDWARE_MARKERS = ("InitializeMacOS", "OnDeviceAdded", "EnumeratePorts")
SERIAL_NOT_REQUESTED = "no port was requested"
SERIAL_MARKER_MISSING = "the WebSerial log lacks the block marker"
STOCK_SERIAL_DENIAL_MS = 3000


@dataclass(frozen=True)
class SerialRun:
    present: bool
    request: Mapping[str, Any] | None
    log_text: str = field(repr=False)


def carries_patch(app: Path, number: str) -> bool:
    manifest = manifest_path(app)
    if not manifest.is_file():
        return False
    patches = json.loads(manifest.read_text())["patches"]
    return any(patch["name"].startswith(f"{number}-") for patch in patches)


def serial_run(app: Path, *, gated: bool) -> SerialRun:
    requests = gated and carries_patch(app, SERIAL_BLOCKED_PATCH)
    result = run_browser(
        app,
        variables={
            **SERIAL_LOG_VARIABLES,
            **(SERIAL_BLOCKED_VARIABLES if gated else {}),
        },
        page="serial-blocked.html",
        wait_for="serial" if requests else "ready",
        steps=press_at(140, 90, 100) if requests else None,
    )
    if "error" in result.reports.get("driver", {}):
        raise AssertionError(f"probe failed: {result.reports['driver']['error']}")
    return SerialRun(
        result.reports["ready"]["present"],
        result.reports.get("serial"),
        result.log_text,
    )


def serial_blocked_problems(run: SerialRun) -> list[str]:
    problems: list[str] = []
    if not run.present:
        problems.append("navigator.serial is absent")
    if run.request is None:
        problems.append(SERIAL_NOT_REQUESTED)
    else:
        if not run.request.get("activated"):
            problems.append("the request had no user activation")
        if run.request.get("name") != "NotFoundError":
            problems.append(f"the request settled with {dict(run.request)}")
        if run.request.get("elapsedMs", 0) < STOCK_SERIAL_DENIAL_MS:
            problems.append(
                f"the request settled after {run.request.get('elapsedMs')} ms,"
                f" before the stock {STOCK_SERIAL_DENIAL_MS} ms denial delay"
            )
    if SERIAL_BLOCKED_MARKER not in run.log_text:
        problems.append(SERIAL_MARKER_MISSING)
    problems.extend(
        f"the WebSerial log shows {marker}"
        for marker in SERIAL_HARDWARE_MARKERS
        if marker in run.log_text
    )
    return problems


def detection_report(
    app: Path, prefs: Mapping[str, object] | None = None
) -> dict[str, Any]:
    result = run_browser(
        app,
        variables={},
        page="detect.html",
        wait_for="detect",
        steps=None,
        prefs=prefs,
    )
    return json.loads(
        json.dumps(result.reports["detect"]).replace(result.origin, "ORIGIN")
    )


def environment_differences(left: Any, right: Any, prefix: str = "") -> list[str]:
    if isinstance(left, dict) and isinstance(right, dict):
        differences: list[str] = []
        for key in sorted(set(left) | set(right)):
            if not prefix and key in TIMING_KEYS:
                continue
            if key not in left or key not in right:
                differences.append(f"{prefix}{key}: present in one build only")
                continue
            differences.extend(
                environment_differences(left[key], right[key], f"{prefix}{key}.")
            )
        return differences
    if left != right:
        return [
            f"{prefix.rstrip('.')}: {json.dumps(left)[:120]} != {json.dumps(right)[:120]}"
        ]
    return []
