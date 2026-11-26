from __future__ import annotations

import io
import random
import resource
import statistics
import threading
import time
from collections.abc import Callable
from typing import Final

from PIL import Image

from benchmark.efficiency.harness import Commands
from benchmark.efficiency.usage import MacUsageReader, TreeUsage, cpu_percent
from benchmark.engine.builds import BenchmarkError, Build
from benchmark.engine.extract import (
    click_latencies,
    frames_per_second,
    page_frame_rate,
)
from benchmark.engine.firefox_launch import LAUNCH_TIMEOUT_SECONDS, FixtureServer
from benchmark.engine.scoring import percentile
from benchmark.handoff_viewer import ScriptedViewer, StreamedFrame

STREAM_PAGE: Final = "stream.html"
STREAM_REASON: Final = "watch the stream benchmark page"
STREAM_SETTLE_SECONDS: Final = 10.0
STREAM_IDLE_SECONDS: Final = 6.0
STREAM_WARM_SECONDS: Final = 1.0
STREAM_SECONDS: Final = 10.0
STREAM_CLICKS: Final = 20
STREAM_PROBE_CSS: Final = 40.0
STREAM_PAD: Final = {"x": 550, "y": 400}
STREAM_CLICK_HOLD_SECONDS: Final = 0.03
STREAM_CLICK_GAP_SECONDS: Final = (0.3, 0.5)
STREAM_TAIL_SECONDS: Final = 1.5
STREAM_READER_STOP_SECONDS: Final = 5.0
LIT_LEVEL: Final = 128

Received = tuple[float, bool, int]


def click_pad(viewer: ScriptedViewer) -> None:
    viewer.send({"type": "move", **STREAM_PAD})
    viewer.send({"type": "down", **STREAM_PAD, "button": "left"})
    time.sleep(STREAM_CLICK_HOLD_SECONDS)
    viewer.send({"type": "up", **STREAM_PAD, "button": "left"})


def frame_is_lit(frame: StreamedFrame, viewport: tuple[float, float]) -> bool:
    image = Image.open(io.BytesIO(frame.jpeg))
    image.draft("L", (max(1, image.width // 8), max(1, image.height // 8)))
    grey = image.convert("L")
    x = min(grey.width - 1, int(STREAM_PROBE_CSS / viewport[0] * grey.width))
    y = min(grey.height - 1, int(STREAM_PROBE_CSS / viewport[1] * grey.height))
    level = grey.getpixel((x, y))
    return isinstance(level, int | float) and level > LIT_LEVEL


def receiver_seconds(broker_pid: int | None) -> Callable[[], float]:
    reader = MacUsageReader()

    def seconds() -> float:
        own = resource.getrusage(resource.RUSAGE_SELF)
        broker = None if broker_pid is None else reader.read(broker_pid)
        return (
            own.ru_utime
            + own.ru_stime
            + (0.0 if broker is None else broker.cpu_seconds)
        )

    return seconds


class FrameReader:
    def __init__(self, viewer: ScriptedViewer, viewport: tuple[float, float]) -> None:
        self._viewer = viewer
        self._viewport = viewport
        self._lock = threading.Lock()
        self._frames: list[Received] = []
        self._thread = threading.Thread(target=self._read, daemon=True)
        self._thread.start()

    def _read(self) -> None:
        try:
            while (received := self._viewer.receive()) is not None:
                if isinstance(received, StreamedFrame):
                    at = time.time() * 1000
                    entry = (
                        at,
                        frame_is_lit(received, self._viewport),
                        len(received.jpeg),
                    )
                    with self._lock:
                        self._frames.append(entry)
        except (ConnectionError, OSError):
            return

    def taken(self) -> list[Received]:
        with self._lock:
            taken, self._frames = self._frames, []
        return taken

    def stop(self) -> None:
        self._viewer.end()
        self._thread.join(STREAM_READER_STOP_SECONDS)
        self._viewer.close()
        self._thread.join(STREAM_READER_STOP_SECONDS)
        if self._thread.is_alive():
            raise BenchmarkError("the frame reader outlived its viewer")


def watch(link: str) -> ScriptedViewer:
    viewer = ScriptedViewer.connect(link)
    if not isinstance(viewer, ScriptedViewer):
        raise BenchmarkError(f"the handoff view refused the viewer with {viewer}")
    return viewer


def streamed(
    build: Build,
    commands: Commands,
    server: FixtureServer,
    tree: Callable[[], TreeUsage],
    receiver: Callable[[], float],
) -> dict[str, float]:
    commands.run(0, "open", f"{server.base_url}/{STREAM_PAGE}")
    size = server.wait_for("ready", LAUNCH_TIMEOUT_SECONDS)
    viewport = (float(size[0]), float(size[1]))
    _, handed = commands.run(0, "handoff", STREAM_REASON)
    link = str(handed["link"])
    viewer = watch(link)
    try:
        click_pad(viewer)
    finally:
        viewer.close()
    time.sleep(STREAM_SETTLE_SECONDS)
    with server.condition:
        server.reports["down"].clear()
    before = tree()
    started = time.monotonic()
    idle_window = (time.time() * 1000, 0.0)
    time.sleep(STREAM_IDLE_SECONDS)
    idle_window = (idle_window[0], time.time() * 1000)
    idle = cpu_percent(
        before.cpu_seconds_by_pid(),
        tree().cpu_seconds_by_pid(),
        time.monotonic() - started,
    )
    viewer = watch(link)
    reader = FrameReader(viewer, viewport)
    try:
        time.sleep(STREAM_WARM_SECONDS)
        reader.taken()
        before = tree()
        received_before = receiver()
        started = time.monotonic()
        stream_window = (time.time() * 1000, 0.0)
        time.sleep(STREAM_SECONDS)
        stream_window = (stream_window[0], time.time() * 1000)
        after = tree()
        received_after = receiver()
        elapsed = time.monotonic() - started
        streaming = cpu_percent(
            before.cpu_seconds_by_pid(),
            after.cpu_seconds_by_pid(),
            elapsed,
        )
        receiving = 100 * (received_after - received_before) / elapsed
        quiet = reader.taken()
        for _ in range(STREAM_CLICKS):
            click_pad(viewer)
            time.sleep(random.uniform(*STREAM_CLICK_GAP_SECONDS))
        time.sleep(STREAM_TAIL_SECONDS)
    finally:
        reader.stop()
    frames = quiet + reader.taken()
    with server.condition:
        downs = [tuple(down) for down in server.reports["down"]]
        counts = [(float(at), float(n)) for at, n in server.reports["frames"]]
    trusted = [(float(at), bool(lit)) for at, is_trusted, lit in downs if is_trusted]
    clicks = click_latencies(trusted, [(at, lit) for at, lit, _ in frames])
    if not clicks.latencies_ms or not quiet:
        raise BenchmarkError(f"{build.role} streamed no frame showing a click")
    rates = {
        "stream_page_fps_idle": page_frame_rate(counts, *idle_window),
        "stream_page_fps_streaming": page_frame_rate(counts, *stream_window),
    }
    return {
        **{name: rate for name, rate in rates.items() if rate is not None},
        "stream_fps": frames_per_second([at for at, _, _ in quiet]),
        "stream_down_to_frame_p50": percentile(clicks.latencies_ms, 0.5),
        "stream_down_to_frame_p95": percentile(clicks.latencies_ms, 0.95),
        "stream_cpu_idle": idle,
        "stream_cpu_streaming": streaming,
        "stream_cost": streaming - idle,
        "stream_receiver_cpu": receiving,
        "stream_frame_kb": statistics.median(size for _, _, size in quiet) / 1000,
        "stream_unseen_clicks": float(clicks.unseen + STREAM_CLICKS - len(trusted)),
    }
