from __future__ import annotations

import asyncio
import json
import tempfile
import unittest
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from pathlib import Path
from typing import Any, ClassVar, cast

from tests.firefox_build_support import IOREG, read_displays_asleep
from tests.firefox_live_support import FixtureServer
from tests.live_engines import (
    BrowsingSettings,
    LiveEngineCase,
    Platform,
    platform_specific,
    release_tree_acls,
)
from tests.presented_device import (
    DUMP_SCRIPT,
    IDLE_SECONDS,
    MOVE_INTERVAL_SECONDS,
    MOVE_POINTS,
    PAGE,
    PRESS_FROM,
    PRESS_PHASE_SCRIPT,
    PRESS_TO,
    SETTLE_SECONDS,
    frame_problems,
    idle_intervals,
)


def point(position: Sequence[float]) -> dict[str, float]:
    x, y = position
    return {"x": x, "y": y}


def pointer_move(position: Sequence[float]) -> dict[str, object]:
    return {"kind": "pointer_move", "point": point(position)}


def pointer_press(position: Sequence[float], *, pressed: bool) -> dict[str, object]:
    return {
        "kind": "pointer_press",
        "point": point(position),
        "button": "left",
        "pressed": pressed,
        "clicks": 1,
    }


@dataclass(frozen=True)
class DeviceSample:
    report: Mapping[str, Any]
    idle_until: float
    displays_asleep: bool | None


@platform_specific(Platform.DARWIN, needs=IOREG)
class PresentedDeviceCase(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    samples: ClassVar[dict[type, DeviceSample]] = {}

    async def device_sample(self) -> DeviceSample:
        sample = self.samples.get(type(self))
        if sample is None:
            sample = await self.take_sample()
            self.samples[type(self)] = sample
        return sample

    async def take_sample(self) -> DeviceSample:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            try:
                asleep_before = read_displays_asleep()
                report, idle_until = await self.sample_in(root)
                asleep_after = read_displays_asleep()
            finally:
                release_tree_acls(root)
                self.assert_no_browser_left(root)
        return DeviceSample(
            report,
            idle_until,
            asleep_before if asleep_before == asleep_after else None,
        )

    async def sample_in(self, root: Path) -> tuple[Mapping[str, Any], float]:
        profile = root / "profile"
        driver = self.engine.browsing(
            BrowsingSettings(
                profile_dir=profile,
                profile_authority_path=root / "profile-authority.json",
                ignore_https_errors=False,
                disable_addons=True,
                idle_stop_seconds=0,
            )
        )
        with FixtureServer(pages={"/device": PAGE}) as server:
            await driver.start()
            try:
                tab = (await driver.create_tab(f"{server.url}device")).tab_id
                await asyncio.sleep(SETTLE_SECONDS + IDLE_SECONDS)
                idle = cast(
                    "dict[str, Any]",
                    await driver.run_page_script(tab, DUMP_SCRIPT, None),
                )
                await self.move(driver, tab)
                await asyncio.sleep(SETTLE_SECONDS)
                await driver.run_page_script(tab, PRESS_PHASE_SCRIPT, None)
                await self.press(driver, tab)
                await asyncio.sleep(SETTLE_SECONDS)
                report = await driver.run_page_script(tab, DUMP_SCRIPT, None)
            finally:
                await driver.stop()
        return cast("dict[str, Any]", json.loads(json.dumps(report))), float(
            idle["now"]
        )

    async def move(self, driver: Any, tab: str) -> None:
        loop = asyncio.get_running_loop()
        start = loop.time()
        for index, point in enumerate(MOVE_POINTS):
            await driver.forward_input(tab, pointer_move(point))
            delay = start + (index + 1) * MOVE_INTERVAL_SECONDS - loop.time()
            if delay > 0:
                await asyncio.sleep(delay)

    async def press(self, driver: Any, tab: str) -> None:
        await driver.forward_input(tab, pointer_move(PRESS_FROM))
        await driver.forward_input(tab, pointer_press(PRESS_FROM, pressed=True))
        await asyncio.sleep(MOVE_INTERVAL_SECONDS)
        await driver.forward_input(tab, pointer_move(PRESS_TO))
        await asyncio.sleep(MOVE_INTERVAL_SECONDS)
        await driver.forward_input(tab, pointer_press(PRESS_TO, pressed=False))

    async def frames(self, refresh_rate: int) -> list[str]:
        sample = await self.device_sample()
        intervals = idle_intervals(sample.report, sample.idle_until)
        return frame_problems(
            intervals[-int(IDLE_SECONDS * refresh_rate) :], refresh_rate
        )
