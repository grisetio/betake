from __future__ import annotations

import asyncio
import json
import math
import unittest
from typing import cast
from unittest import mock

from betake.device_identity import (
    SCREEN_HEIGHT,
    STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
    WINDOW_HEIGHT,
    WINDOW_WIDTH,
)
from betake.driver import SemanticDriver, WindowRoom, WindowSize
from betake.handoff_window import (
    MAX_VIEWER_SIDE,
    MIN_VIEWER_SIDE,
    MIN_WINDOW_HEIGHT,
    MIN_WINDOW_WIDTH,
    WINDOW_STEP,
    ViewerArea,
    WindowFit,
    parse_viewer_report,
    window_size,
)
from betake.protocol.errors import ProtocolError

ROOM = WindowRoom(
    WindowSize(WINDOW_WIDTH, WINDOW_HEIGHT),
    WindowSize(0, 86),
    SCREEN_HEIGHT - STOCK_MACOS_RESERVED_SCREEN_HEIGHT,
)
FOLDED = ViewerArea(475, 605)
UNFOLDED = ViewerArea(840, 700)
TAB = "tab-1"
GRACE = 0.05


def viewport(size: WindowSize, room: WindowRoom = ROOM) -> tuple[int, int]:
    return size.width - room.chrome.width, size.height - room.chrome.height


class WindowSizeTests(unittest.TestCase):
    def test_viewers_get_stepped_desktop_windows_in_their_proportions(self) -> None:
        cases = {
            FOLDED: WindowSize(600, 840),
            UNFOLDED: WindowSize(840, 760),
            ViewerArea(820, 1180): WindowSize(640, 1004),
            ViewerArea(1180, 820): WindowSize(1200, 880),
            ViewerArea(850, 390): WindowSize(1160, 600),
            ViewerArea(1280, 720): WindowSize(1280, 800),
        }
        for area, expected in cases.items():
            with self.subTest(area=area):
                self.assertEqual(expected, window_size(area, ROOM))

    def test_a_desktop_viewer_as_wide_as_the_normal_window_changes_nothing(
        self,
    ) -> None:
        for area in (ViewerArea(1440, 800), ViewerArea(1920, 1000)):
            with self.subTest(area=area):
                self.assertIsNone(window_size(area, ROOM))

    def test_every_window_stays_plausible_and_fits_inside_its_viewer(self) -> None:
        for width in range(MIN_VIEWER_SIDE, WINDOW_WIDTH, 7):
            for height in range(MIN_VIEWER_SIDE, 2400, 11):
                area = ViewerArea(width, height)
                size = window_size(area, ROOM)
                if size is None:
                    self.fail(f"{area} kept the normal window")
                self.assertGreaterEqual(size.width, MIN_WINDOW_WIDTH, area)
                self.assertLessEqual(size.width, WINDOW_WIDTH, area)
                self.assertEqual(0, size.width % WINDOW_STEP, area)
                self.assertGreaterEqual(size.height, MIN_WINDOW_HEIGHT, area)
                self.assertLessEqual(size.height, ROOM.available_height, area)
                if size.height != ROOM.available_height:
                    self.assertEqual(0, size.height % WINDOW_STEP, area)
                page_width, page_height = viewport(size)
                viewer_high = page_width * height / width
                squat = (size.width, size.height) == (WINDOW_WIDTH, MIN_WINDOW_HEIGHT)
                self.assertTrue(page_height <= viewer_high + 1e-6 or squat, area)
                if MIN_WINDOW_HEIGHT < size.height < ROOM.available_height:
                    self.assertGreater(page_height, viewer_high - WINDOW_STEP, area)

    def test_the_window_is_never_the_viewers_own_odd_size(self) -> None:
        area = ViewerArea(413, 771)
        size = window_size(area, ROOM)
        assert size is not None
        self.assertNotIn(413, (size.width, *viewport(size)))
        self.assertNotIn(771, (size.height, *viewport(size)))

    def test_a_narrow_normal_window_is_never_widened(self) -> None:
        room = WindowRoom(WindowSize(560, 700), WindowSize(0, 80), 700)
        self.assertEqual(WindowSize(560, 700), window_size(FOLDED, room) or room.normal)
        self.assertIsNone(window_size(FOLDED, room))


class ViewerReportTests(unittest.TestCase):
    def test_the_viewer_reports_its_usable_area(self) -> None:
        self.assertEqual(
            ViewerArea(411.5, 760),
            parse_viewer_report('{"type":"area","width":411.5,"height":760}'),
        )

    def test_malformed_or_absurd_reports_are_ignored(self) -> None:
        for payload in (
            "not json",
            "[]",
            '{"type":"tap","width":400,"height":800}',
            '{"type":"area","width":400}',
            '{"type":"area","width":"400","height":800}',
            '{"type":"area","width":true,"height":800}',
            '{"type":"area","width":NaN,"height":800}',
            '{"type":"area","width":Infinity,"height":800}',
            json.dumps({"type": "area", "width": MIN_VIEWER_SIDE - 1, "height": 800}),
            json.dumps({"type": "area", "width": 400, "height": MAX_VIEWER_SIDE + 1}),
            '{"type":"area","width":-400,"height":800}',
        ):
            with self.subTest(payload=payload):
                self.assertIsNone(parse_viewer_report(payload))


class RecordingDriver:
    def __init__(self, room: WindowRoom | None = ROOM) -> None:
        self.room = room
        self.rooms = 0
        self.sizes: list[WindowSize | None] = []
        self.fails = False
        self.release: asyncio.Event | None = None

    async def window_room(self, tab_id: str) -> WindowRoom | None:
        self.rooms += 1
        return self.room

    async def size_window(self, tab_id: str, size: WindowSize | None) -> None:
        self.sizes.append(size)
        if self.release is not None:
            await self.release.wait()
        if self.fails:
            raise ProtocolError("not_found", "tab was not found")


async def settled() -> None:
    for _ in range(5):
        await asyncio.sleep(0)


class LoopClock:
    def __init__(self) -> None:
        self.now = 0.0

    def time(self) -> float:
        return self.now

    async def advance(self, seconds: float) -> None:
        self.now += seconds
        await settled()


class WindowFitTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self.clock = LoopClock()
        loop = asyncio.get_running_loop()
        self.enterContext(mock.patch.object(loop, "time", self.clock.time))
        self.enterContext(mock.patch.object(loop, "slow_callback_duration", math.inf))

    def fit(self, driver: RecordingDriver) -> WindowFit:
        return WindowFit(cast("SemanticDriver", driver), TAB, GRACE)

    async def test_a_report_resizes_the_window_and_the_end_restores_it(self) -> None:
        driver = RecordingDriver()
        fit = self.fit(driver)
        fit.viewer_present()
        fit.report(FOLDED)
        await settled()
        self.assertEqual([WindowSize(600, 840)], driver.sizes)

        await fit.restore()

        self.assertEqual([WindowSize(600, 840), None], driver.sizes)
        fit.report(UNFOLDED)
        fit.viewer_gone()
        await self.clock.advance(GRACE * 2)
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)

    async def test_a_wide_desktop_viewer_never_resizes(self) -> None:
        driver = RecordingDriver()
        fit = self.fit(driver)
        fit.report(ViewerArea(1920, 1000))
        await settled()
        await fit.restore()
        self.assertEqual([], driver.sizes)

    async def test_reports_that_round_to_the_same_window_resize_once(self) -> None:
        driver = RecordingDriver()
        fit = self.fit(driver)
        fit.report(FOLDED)
        await settled()
        fit.report(ViewerArea(470, 600))
        await settled()
        self.assertEqual([WindowSize(600, 840)], driver.sizes)
        self.assertEqual(1, driver.rooms)

    async def test_a_newer_viewer_brings_its_own_size(self) -> None:
        driver = RecordingDriver()
        fit = self.fit(driver)
        fit.viewer_present()
        fit.report(FOLDED)
        await settled()
        fit.viewer_gone()
        fit.viewer_present()
        fit.report(UNFOLDED)
        await settled()
        fit.viewer_gone()
        fit.viewer_present()
        fit.report(ViewerArea(1920, 1000))
        await settled()
        self.assertEqual(
            [WindowSize(600, 840), WindowSize(840, 760), None], driver.sizes
        )

    async def test_a_brief_drop_keeps_the_size_and_a_long_one_restores(self) -> None:
        driver = RecordingDriver()
        fit = self.fit(driver)
        fit.viewer_present()
        fit.report(FOLDED)
        await settled()
        fit.viewer_gone()
        await self.clock.advance(GRACE / 2)
        fit.viewer_present()
        await self.clock.advance(GRACE * 2)
        self.assertEqual([WindowSize(600, 840)], driver.sizes)

        fit.viewer_gone()
        await self.clock.advance(GRACE * 2)
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)
        fit.viewer_present()
        await settled()
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)
        await fit.restore()
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)

    async def test_the_restore_finishes_before_restore_returns(self) -> None:
        driver = RecordingDriver()
        driver.release = asyncio.Event()
        fit = self.fit(driver)
        fit.report(FOLDED)
        await settled()
        restoring = asyncio.ensure_future(fit.restore())
        await settled()
        self.assertFalse(restoring.done())
        driver.release.set()
        await restoring
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)
        self.assertIsNone(fit.applied)

    async def test_a_report_during_a_resize_is_followed_afterwards(self) -> None:
        driver = RecordingDriver()
        driver.release = asyncio.Event()
        fit = self.fit(driver)
        fit.report(FOLDED)
        await settled()
        fit.report(UNFOLDED)
        driver.release.set()
        await settled()
        self.assertEqual([WindowSize(600, 840), WindowSize(840, 760)], driver.sizes)

    async def test_a_failed_resize_is_still_restored_and_the_failure_kept_quiet(
        self,
    ) -> None:
        driver = RecordingDriver()
        driver.fails = True
        fit = self.fit(driver)
        fit.report(FOLDED)
        await settled()
        await fit.restore()
        self.assertEqual([WindowSize(600, 840), None], driver.sizes)

    async def test_an_engine_that_keeps_its_window_is_never_resized(self) -> None:
        driver = RecordingDriver(room=None)
        fit = self.fit(driver)
        fit.report(FOLDED)
        await settled()
        fit.report(UNFOLDED)
        await settled()
        await fit.restore()
        self.assertEqual([], driver.sizes)
        self.assertEqual(1, driver.rooms)


if __name__ == "__main__":
    unittest.main()
