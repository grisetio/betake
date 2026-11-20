from __future__ import annotations

import asyncio
import dataclasses
import io
import random
import resource
import statistics
import time
from collections.abc import Callable
from pathlib import Path
from typing import Any, Final

from PIL import Image

from benchmark.efficiency.usage import TreeUsage, cpu_percent
from benchmark.engine.builds import REFRESH_RATE, BenchmarkError, Build
from benchmark.engine.extract import (
    click_latencies,
    frames_per_second,
    page_frame_rate,
)
from benchmark.engine.scoring import percentile
from betake.driver import (
    DriverFrame,
    DriverPoint,
    PointerButton,
    PointerMove,
    PointerPress,
    SemanticDriver,
)
from betake.private_browsing import firefox_browsing
from tests.firefox_build_support import LAUNCH_TIMEOUT_SECONDS, FixtureServer
from tests.live_engines import (
    FIREFOX_BUILDS,
    BrowsingSettings,
    Engine,
    firefox_config,
)
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

STREAM_IDENTITY: Final = dataclasses.replace(
    SYNTHETIC_IDENTITY, refresh_rate=REFRESH_RATE
)
STREAM_PAGE: Final = "stream.html"
STREAM_SETTLE_SECONDS: Final = 10.0
STREAM_IDLE_SECONDS: Final = 6.0
STREAM_WARM_SECONDS: Final = 1.0
STREAM_SECONDS: Final = 10.0
STREAM_CLICKS: Final = 20
STREAM_PROBE_CSS: Final = 40.0
STREAM_PAD: Final = DriverPoint(550, 400)
STREAM_CLICK_HOLD_SECONDS: Final = 0.03
STREAM_CLICK_GAP_SECONDS: Final = (0.3, 0.5)
STREAM_TAIL_SECONDS: Final = 1.5
LIT_LEVEL: Final = 128


async def click_pad(driver: SemanticDriver, tab: str) -> None:
    await driver.forward_input(tab, PointerMove(STREAM_PAD))
    await driver.forward_input(tab, PointerPress(STREAM_PAD, PointerButton.LEFT, True))
    await asyncio.sleep(STREAM_CLICK_HOLD_SECONDS)
    await driver.forward_input(tab, PointerPress(STREAM_PAD, PointerButton.LEFT, False))


def driver_for(build: Build, root: Path) -> SemanticDriver:
    settings = BrowsingSettings(
        profile_dir=root / "profile",
        profile_authority_path=root / "profile-authority.json",
        ignore_https_errors=False,
        disable_addons=True,
        idle_stop_seconds=0,
    )
    config = firefox_config(FIREFOX_BUILDS[build.engine], build.browser_dir, settings)
    if build.engine is Engine.FIREFOX_PATCHED:
        config = dataclasses.replace(config, machine_identity=STREAM_IDENTITY)
    return firefox_browsing(config, idle_stop_seconds=0)


def self_cpu_seconds() -> float:
    own = resource.getrusage(resource.RUSAGE_SELF)
    return own.ru_utime + own.ru_stime


def frame_is_lit(frame: DriverFrame, viewport: tuple[float, float]) -> bool:
    image = Image.open(io.BytesIO(frame.jpeg))
    image.draft("L", (max(1, image.width // 8), max(1, image.height // 8)))
    grey = image.convert("L")
    x = min(grey.width - 1, int(STREAM_PROBE_CSS / viewport[0] * grey.width))
    y = min(grey.height - 1, int(STREAM_PROBE_CSS / viewport[1] * grey.height))
    level = grey.getpixel((x, y))
    return isinstance(level, int | float) and level > LIT_LEVEL


async def streamed(
    build: Build,
    root: Path,
    server: FixtureServer,
    tree: Callable[[], TreeUsage],
) -> dict[str, float]:
    driver = driver_for(build, root)
    frames: list[tuple[float, bool, int]] = []
    quiet: list[tuple[float, bool, int]] = []
    downs: list[tuple[Any, ...]] = []
    counts: list[tuple[float, float]] = []
    idle_window = stream_window = (0.0, 0.0)
    await driver.start()
    try:
        tab = (await driver.create_tab(f"{server.base_url}/{STREAM_PAGE}")).tab_id
        size = await asyncio.to_thread(server.wait_for, "ready", LAUNCH_TIMEOUT_SECONDS)
        viewport = (float(size[0]), float(size[1]))
        await click_pad(driver, tab)
        await asyncio.sleep(STREAM_SETTLE_SECONDS)
        with server.condition:
            server.reports["down"].clear()
        before = await asyncio.to_thread(tree)
        started = time.monotonic()
        idle_window = (time.time() * 1000, idle_window[1])
        await asyncio.sleep(STREAM_IDLE_SECONDS)
        idle_window = (idle_window[0], time.time() * 1000)
        idle = cpu_percent(
            before.cpu_seconds_by_pid(),
            (await asyncio.to_thread(tree)).cpu_seconds_by_pid(),
            time.monotonic() - started,
        )

        def on_frame(frame: DriverFrame) -> None:
            frames.append(
                (time.time() * 1000, frame_is_lit(frame, viewport), len(frame.jpeg))
            )

        async with driver.stream_tab(tab, on_frame):
            await asyncio.sleep(STREAM_WARM_SECONDS)
            frames.clear()
            before = await asyncio.to_thread(tree)
            own_before = self_cpu_seconds()
            started = time.monotonic()
            stream_window = (time.time() * 1000, stream_window[1])
            await asyncio.sleep(STREAM_SECONDS)
            stream_window = (stream_window[0], time.time() * 1000)
            elapsed = time.monotonic() - started
            streaming = cpu_percent(
                before.cpu_seconds_by_pid(),
                (await asyncio.to_thread(tree)).cpu_seconds_by_pid(),
                elapsed,
            )
            receiver = 100 * (self_cpu_seconds() - own_before) / elapsed
            quiet = list(frames)
            for _ in range(STREAM_CLICKS):
                await click_pad(driver, tab)
                await asyncio.sleep(random.uniform(*STREAM_CLICK_GAP_SECONDS))
            await asyncio.sleep(STREAM_TAIL_SECONDS)
        with server.condition:
            downs = [tuple(down) for down in server.reports["down"]]
            counts = [(float(at), float(n)) for at, n in server.reports["frames"]]
    finally:
        await driver.stop()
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
        "stream_receiver_cpu": receiver,
        "stream_frame_kb": statistics.median(size for _, _, size in quiet) / 1000,
        "stream_unseen_clicks": float(clicks.unseen + STREAM_CLICKS - len(trusted)),
    }
