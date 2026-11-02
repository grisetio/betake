from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import Any, ClassVar, Final, cast

from live_web.device_identity import DISPLAY_REFRESH_RATE
from live_web.driver import DriverPoint, PointerButton, PointerMove, PointerPress
from tests.firefox_build_support import read_displays_asleep
from tests.firefox_live_support import FixtureServer
from tests.live_engines import (
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    engine_specific,
    release_tree_acls,
)
from tests.machine_identity_fixtures import SYNTHETIC_CAPTURE, SYNTHETIC_IDENTITY
from tests.presented_device import (
    DUMP_SCRIPT,
    IDLE_SECONDS,
    MOVE_INTERVAL_SECONDS,
    MOVES,
    PAGE,
    PRESS_PHASE_SCRIPT,
    batching_problems,
    display_problems,
    frame_problems,
    idle_intervals,
    locale_problems,
    offset_problems,
    press_problems,
    window_problems,
)

SETTLE_SECONDS: Final = 0.5
DISPLAY_AWAKE: Final = (
    "the display is awake, so this run cannot show the claimed rate holding"
    " while it sleeps"
)
DISPLAY_ASLEEP: Final = (
    "the display is asleep, and the suite never wakes it to show the claimed"
    " rate holding while it is awake"
)
DISPLAY_CHANGED: Final = "the display woke or slept during the sample"
FIREFOX_TESTS: Final = (
    "tests.test_camoufox_machine_identity.FirefoxMachineIdentityTests"
)
CAMOUFOX_TESTS: Final = (
    "tests.test_camoufox_machine_identity.CamoufoxGeneratedIdentityTests"
)


@dataclass(frozen=True)
class DeviceSample:
    report: Mapping[str, Any]
    idle_until: float
    displays_asleep: bool | None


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
        self.engine.prepare_profile(profile)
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
                await driver.stop()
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


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_TESTS)
class FirefoxMachineIdentityTests(PresentedDeviceCase):
    async def test_frames_keep_the_claimed_rate_with_the_display_asleep(
        self,
    ) -> None:
        sample = await self.device_sample()
        if sample.displays_asleep is None:
            self.skipTest(DISPLAY_CHANGED)
        if not sample.displays_asleep:
            self.skipTest(DISPLAY_AWAKE)

        self.assertEqual([], await self.frames(SYNTHETIC_IDENTITY.refresh_rate))

    async def test_frames_keep_the_claimed_rate_with_the_display_awake(
        self,
    ) -> None:
        sample = await self.device_sample()
        if sample.displays_asleep is None:
            self.skipTest(DISPLAY_CHANGED)
        if sample.displays_asleep:
            self.skipTest(DISPLAY_ASLEEP)

        self.assertEqual([], await self.frames(SYNTHETIC_IDENTITY.refresh_rate))

    async def test_moves_sent_faster_than_frames_reach_the_page_once_a_frame(
        self,
    ) -> None:
        sample = await self.device_sample()

        self.assertEqual([], batching_problems(sample.report, MOVES))

    async def test_event_screen_offsets_match_the_window_and_its_chrome(self) -> None:
        self.assertEqual([], offset_problems((await self.device_sample()).report))

    async def test_the_window_lies_inside_the_available_screen(self) -> None:
        self.assertEqual([], window_problems((await self.device_sample()).report))

    async def test_presses_report_the_buttons_and_pressure_of_a_mouse(self) -> None:
        self.assertEqual([], press_problems((await self.device_sample()).report))

    async def test_the_display_matches_the_capture(self) -> None:
        report = (await self.device_sample()).report

        self.assertEqual([], display_problems(report, SYNTHETIC_CAPTURE))

    async def test_the_time_zone_and_languages_match_the_capture(self) -> None:
        report = (await self.device_sample()).report

        self.assertEqual([], locale_problems(report, SYNTHETIC_CAPTURE))


@engine_specific(Engine.CAMOUFOX, covered_by=FIREFOX_TESTS)
class CamoufoxGeneratedIdentityTests(PresentedDeviceCase):
    async def test_frames_miss_the_claimed_rate(self) -> None:
        self.assertNotEqual([], await self.frames(DISPLAY_REFRESH_RATE))

    async def test_moves_sent_faster_than_frames_arrive_several_a_frame(
        self,
    ) -> None:
        sample = await self.device_sample()

        self.assertNotEqual([], batching_problems(sample.report, MOVES))

    async def test_event_screen_offsets_contradict_the_window(self) -> None:
        self.assertNotEqual([], offset_problems((await self.device_sample()).report))

    async def test_the_display_differs_from_the_capture(self) -> None:
        report = (await self.device_sample()).report

        self.assertNotEqual([], display_problems(report, SYNTHETIC_CAPTURE))

    async def test_the_time_zone_and_languages_differ_from_the_capture(self) -> None:
        report = (await self.device_sample()).report

        self.assertNotEqual([], locale_problems(report, SYNTHETIC_CAPTURE))


if __name__ == "__main__":
    unittest.main()
