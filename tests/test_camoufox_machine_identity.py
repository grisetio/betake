from __future__ import annotations

import unittest
from typing import Final

from tests.live_engines import Engine, engine_specific
from tests.machine_identity_fixtures import SYNTHETIC_CAPTURE, SYNTHETIC_IDENTITY
from tests.presented_device import (
    MOVES,
    batching_problems,
    display_problems,
    locale_problems,
    offset_problems,
    press_problems,
    window_problems,
)
from tests.presented_device_case import PresentedDeviceCase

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
    async def test_frames_miss_the_captured_rate(self) -> None:
        self.assertNotEqual([], await self.frames(SYNTHETIC_IDENTITY.refresh_rate))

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
