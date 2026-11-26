from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any, ClassVar, Final, cast

from betake.driver import DriverPoint, PointerButton, PointerMove, PointerPress
from tests.firefox_build_support import IOREG, read_displays_asleep
from tests.firefox_live_support import FixtureServer
from tests.live_engines import (
    BrowsingSettings,
    LiveEngineCase,
    Platform,
    platform_specific,
    release_driver,
    release_tree_acls,
)
from tests.presented_device import (
    DUMP_SCRIPT,
    IDLE_SECONDS,
    MOVE_INTERVAL_SECONDS,
    MOVES,
    PAGE,
    PRESS_PHASE_SCRIPT,
    frame_problems,
    idle_intervals,
)

SETTLE_SECONDS: Final = 0.5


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
                    "dict[str, Any]", await driver.run_page_script(tab, DUMP_SCRIPT)
                )
                await self.move(driver, tab)
                await asyncio.sleep(SETTLE_SECONDS)
                await driver.run_page_script(tab, PRESS_PHASE_SCRIPT)
                await self.press(driver, tab)
                await asyncio.sleep(SETTLE_SECONDS)
                report = await driver.run_page_script(tab, DUMP_SCRIPT)
            finally:
                try:
                    await driver.stop()
                finally:
                    await release_driver(driver)
        return cast("dict[str, Any]", report), float(idle["now"])

    async def move(self, driver: Any, tab: str) -> None:
        loop = asyncio.get_running_loop()
        start = loop.time()
        for index in range(MOVES):
            point = DriverPoint(120 + 7 * index, 300 + 3 * (index % 20))
            await driver.forward_input(tab, PointerMove(point))
            delay = start + (index + 1) * MOVE_INTERVAL_SECONDS - loop.time()
            if delay > 0:
                await asyncio.sleep(delay)

    async def press(self, driver: Any, tab: str) -> None:
        start, end = DriverPoint(400, 400), DriverPoint(430, 410)
        await driver.forward_input(tab, PointerMove(start))
        await driver.forward_input(tab, PointerPress(start, PointerButton.LEFT, True))
        await asyncio.sleep(MOVE_INTERVAL_SECONDS)
        await driver.forward_input(tab, PointerMove(end))
        await asyncio.sleep(MOVE_INTERVAL_SECONDS)
        await driver.forward_input(tab, PointerPress(end, PointerButton.LEFT, False))

    async def frames(self, refresh_rate: int) -> list[str]:
        sample = await self.device_sample()
        intervals = idle_intervals(sample.report, sample.idle_until)
        return frame_problems(
            intervals[-int(IDLE_SECONDS * refresh_rate) :], refresh_rate
        )
