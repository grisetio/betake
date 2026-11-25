from __future__ import annotations

import asyncio
import unittest
from typing import Final

from tests.firefox_build_support import FixtureServer
from tests.firefox_live_support import FirefoxCase
from tests.live_engines import engine_neutral, serial_live

FIRST_WINDOW_PAGE: Final = "first-window.html"
FIRST_WINDOW_REPORT: Final = "first-window"
LAUNCHES: Final = 5
REPORT_SECONDS: Final = 15.0


@serial_live("checks initial window focus across launches")
@engine_neutral
class FirstWindowFocusTests(FirefoxCase):
    async def test_a_tab_opened_at_launch_loads_in_the_active_window(self) -> None:
        reports = []
        for _ in range(LAUNCHES):
            driver = await self.started()
            with FixtureServer() as site:
                await driver.create_tab(f"{site.base_url}/{FIRST_WINDOW_PAGE}")
                try:
                    report = await asyncio.to_thread(
                        site.wait_for, FIRST_WINDOW_REPORT, REPORT_SECONDS
                    )
                except TimeoutError:
                    report = None
            await driver.stop()
            reports.append(report and report["focused"])

        self.assertEqual([True] * LAUNCHES, reports)


if __name__ == "__main__":
    unittest.main()
