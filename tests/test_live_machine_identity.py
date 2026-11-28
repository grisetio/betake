from __future__ import annotations

import unittest
from typing import Final

from tests.live_engines import (
    Engine,
    Platform,
    alternative_to,
    engine_specific,
    quarantined,
    serial_live,
)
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
MACHINE_IDENTITY: Final = "#260"


@serial_live("measures machine identity timing and display properties")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=MACHINE_IDENTITY)
class FirefoxMachineIdentityTests(PresentedDeviceCase):
    @alternative_to("test_frames_keep_the_claimed_rate_with_the_display_awake")
    async def test_frames_keep_the_claimed_rate_with_the_display_asleep(
        self,
    ) -> None:
        sample = await self.device_sample()
        if sample.displays_asleep is None:
            self.skipTest(DISPLAY_CHANGED)
        if not sample.displays_asleep:
            self.skipTest(DISPLAY_AWAKE)

        self.assertEqual([], await self.frames(SYNTHETIC_IDENTITY["refresh_rate"]))

    @alternative_to("test_frames_keep_the_claimed_rate_with_the_display_asleep")
    @quarantined(557, Platform.DARWIN)
    async def test_frames_keep_the_claimed_rate_with_the_display_awake(
        self,
    ) -> None:
        sample = await self.device_sample()
        if sample.displays_asleep is None:
            self.skipTest(DISPLAY_CHANGED)
        if sample.displays_asleep:
            self.skipTest(DISPLAY_ASLEEP)

        self.assertEqual([], await self.frames(SYNTHETIC_IDENTITY["refresh_rate"]))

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


if __name__ == "__main__":
    unittest.main()
