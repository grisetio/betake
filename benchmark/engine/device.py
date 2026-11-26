from __future__ import annotations

import contextlib
import json
import time
from collections.abc import Iterator, Mapping
from dataclasses import dataclass
from typing import Any, Final

from benchmark.efficiency.harness import Commands
from benchmark.engine.builds import BenchmarkError
from benchmark.engine.firefox_launch import LAUNCH_TIMEOUT_SECONDS, FixtureServer
from benchmark.engine.host import read_displays_asleep
from benchmark.engine.stream import STREAM_READER_STOP_SECONDS, watch
from benchmark.handoff_viewer import ScriptedViewer, ViewerReader
from benchmark.synthetic_identity import SYNTHETIC_CAPTURE, synthetic_identity_record
from tests.presented_device import (
    DUMP_EVENT,
    IDLE_SECONDS,
    MOVE_INTERVAL_SECONDS,
    MOVE_POINTS,
    MOVES,
    PAGE,
    PRESS_FROM,
    PRESS_PHASE_EVENT,
    PRESS_TO,
    SETTLE_SECONDS,
    batching_problems,
    display_problems,
    frame_problems,
    idle_intervals,
    locale_problems,
    offset_problems,
    press_problems,
    window_problems,
)

IDENTITY_RECORD: Final = synthetic_identity_record()
IDENTITY_REFRESH_RATE: Final = int(IDENTITY_RECORD["refresh_rate"])
DEVICE_PAGE: Final = "device.html"
DEVICE_REASON: Final = "check the presented device"
IDLE_REPORT: Final = "device-idle"
MOVED_REPORT: Final = "device-moved"
RELEASED_REPORT: Final = "device-released"
PRESSES_STEP: Final = "device-presses"
PRESSING_REPORT: Final = "device-pressing"
DUMP_STEP: Final = "device-dump"
DEVICE_REPORT: Final = "device"
STEP_POLL_MS: Final = 100
ARRIVAL_SECONDS: Final = 5.0
MOVE_INTERVAL_MS: Final = MOVE_INTERVAL_SECONDS * 1000
FRAMES_CHECKS: Final = {
    True: "frames keep the claimed rate with the display asleep",
    False: "frames keep the claimed rate with the display awake",
}
ARRIVALS_CHECK: Final = "the last move and the release reach the page"


@dataclass(frozen=True)
class DeviceSample:
    report: Mapping[str, Any]
    idle_until: float
    displays_asleep: bool | None
    unarrived: tuple[str, ...] = ()


def device_page() -> str:
    driver = (
        "<script>(async () => {"
        "const sleep = (ms) => new Promise((done) => setTimeout(done, ms));"
        "const post = (name, body) => fetch(`/report/${name}`,"
        " { method: 'POST', body: JSON.stringify(body) });"
        "const step = async (name) => {"
        " while ((await fetch(`/await/${name}`, { cache: 'no-store' })).status"
        f" !== 200) {{ await sleep({STEP_POLL_MS}); }} }};"
        "const arrived = (type, [x, y], name) => { const seen = (event) => {"
        " if (event.clientX === x && event.clientY === y) {"
        " removeEventListener(type, seen, true); post(name, {}); } };"
        " addEventListener(type, seen, true); };"
        f"arrived('pointermove', {json.dumps(MOVE_POINTS[-1])}, '{MOVED_REPORT}');"
        f"arrived('pointerup', {json.dumps(PRESS_TO)}, '{RELEASED_REPORT}');"
        "await new Promise((done) => addEventListener('load', done, { once: true }));"
        f"await sleep({round((SETTLE_SECONDS + IDLE_SECONDS) * 1000)});"
        f"await post('{IDLE_REPORT}', {{ now: performance.now() }});"
        f"await step('{PRESSES_STEP}');"
        f"document.dispatchEvent(new Event('{PRESS_PHASE_EVENT}'));"
        f"await post('{PRESSING_REPORT}', {{}});"
        f"await step('{DUMP_STEP}');"
        f"document.dispatchEvent(new Event('{DUMP_EVENT}'));"
        f"await post('{DEVICE_REPORT}',"
        " JSON.parse(document.documentElement.dataset.device));"
        "})();</script>"
    )
    return PAGE.replace("</body>", f"{driver}</body>")


def arrived(server: FixtureServer, report: str, unarrived: list[str]) -> None:
    try:
        server.wait_for(report, ARRIVAL_SECONDS)
    except TimeoutError as error:
        unarrived.append(str(error))


def released(server: FixtureServer, step: str) -> None:
    with server.condition:
        server.reports[step].append({})
        server.condition.notify_all()


def point(at: tuple[int, int]) -> dict[str, int]:
    return {"x": at[0], "y": at[1]}


def move(viewer: ScriptedViewer) -> None:
    start = time.monotonic()
    for index, at in enumerate(MOVE_POINTS):
        viewer.send(
            {"type": "moves", "points": [{**point(at), "t": index * MOVE_INTERVAL_MS}]}
        )
        delay = start + (index + 1) * MOVE_INTERVAL_SECONDS - time.monotonic()
        if delay > 0:
            time.sleep(delay)


def press(viewer: ScriptedViewer) -> None:
    viewer.send({"type": "move", **point(PRESS_FROM)})
    viewer.send({"type": "down", **point(PRESS_FROM), "button": "left"})
    time.sleep(MOVE_INTERVAL_SECONDS)
    viewer.send({"type": "move", **point(PRESS_TO)})
    time.sleep(MOVE_INTERVAL_SECONDS)
    viewer.send({"type": "up", **point(PRESS_TO), "button": "left"})


@contextlib.contextmanager
def watched(link: str) -> Iterator[ScriptedViewer]:
    viewer = watch(link)
    reader = ViewerReader(viewer)
    try:
        if reader.wait_frame(LAUNCH_TIMEOUT_SECONDS) is None:
            raise BenchmarkError("no frame reached the device viewer")
        yield viewer
    finally:
        viewer.end()
        reader.thread.join(STREAM_READER_STOP_SECONDS)
        viewer.close()
        reader.thread.join(STREAM_READER_STOP_SECONDS)
    if reader.thread.is_alive():
        raise BenchmarkError("the device viewer's reader outlived its viewer")


def device_sample(commands: Commands, server: FixtureServer) -> DeviceSample:
    asleep_before = read_displays_asleep()
    commands.run(0, "open", f"{server.base_url}/{DEVICE_PAGE}")
    idle = server.wait_for(IDLE_REPORT, LAUNCH_TIMEOUT_SECONDS)
    _, handed = commands.run(0, "handoff", DEVICE_REASON)
    unarrived: list[str] = []
    with watched(str(handed["link"])) as viewer:
        move(viewer)
        arrived(server, MOVED_REPORT, unarrived)
        time.sleep(SETTLE_SECONDS)
        released(server, PRESSES_STEP)
        server.wait_for(PRESSING_REPORT, LAUNCH_TIMEOUT_SECONDS)
        press(viewer)
        arrived(server, RELEASED_REPORT, unarrived)
        time.sleep(SETTLE_SECONDS)
        released(server, DUMP_STEP)
        report = server.wait_for(DEVICE_REPORT, LAUNCH_TIMEOUT_SECONDS)
    asleep_after = read_displays_asleep()
    return DeviceSample(
        report,
        float(idle["now"]),
        asleep_before if asleep_before == asleep_after else None,
        tuple(unarrived),
    )


def identity_failures(sample: DeviceSample, refresh_rate: int) -> list[str]:
    report = sample.report
    checks = {
        ARRIVALS_CHECK: list(sample.unarrived),
        "moves sent faster than frames reach the page once a frame": (
            batching_problems(report, MOVES)
        ),
        "event screen offsets match the window and its chrome": offset_problems(report),
        "the window lies inside the available screen": window_problems(report),
        "presses report the buttons and pressure of a mouse": press_problems(report),
        "the display matches the capture": display_problems(report, SYNTHETIC_CAPTURE),
        "the time zone and languages match the capture": locale_problems(
            report, SYNTHETIC_CAPTURE
        ),
    }
    if sample.displays_asleep is not None:
        intervals = idle_intervals(report, sample.idle_until)
        checks[FRAMES_CHECKS[sample.displays_asleep]] = frame_problems(
            intervals[-int(IDLE_SECONDS * refresh_rate) :], refresh_rate
        )
    return [
        f"{name}: {'; '.join(problems)}"
        for name, problems in checks.items()
        if problems
    ]
