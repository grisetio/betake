from __future__ import annotations

import asyncio
import unittest
from typing import Final

from benchmark.engine.builds import find_app
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    FixtureServer,
    run_browser,
)
from tests.firefox_live_support import FirefoxCase, mozilla_app, needs_mozilla_build
from tests.live_adapter import LiveAdapter
from tests.live_engines import Engine, engine_specific, serial_live

PATCHED_FIREFOX_ISSUE: Final = "#289"
FONTS_PAGE: Final = "fonts.html"
FONTS_REPORT: Final = "fonts"
PRIVATE_JAR: Final = "fonts"
MACOS_FONTS_OFF_THE_BASE_LIST: Final = (
    "Herculanum",
    "Party LET",
    "Academy Engraved LET",
    "Kefa III",
    "STIX Two Text",
)


@serial_live("compares font parity against Mozilla build")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=PATCHED_FIREFOX_ISSUE)
@needs_mozilla_build
class FontParityTests(FirefoxCase):
    def stock_report(self) -> dict[str, bool]:
        result = run_browser(
            mozilla_app(find_app(self.engine.browser_dir)),
            variables={},
            page=FONTS_PAGE,
            wait_for=FONTS_REPORT,
            steps=None,
        )
        return result.reports[FONTS_REPORT]

    async def driven_report(
        self, driver: LiveAdapter, jar: str | None = None
    ) -> dict[str, bool]:
        with FixtureServer() as site:
            await driver.create_tab(f"{site.base_url}/{FONTS_PAGE}", jar=jar)
            return await asyncio.to_thread(
                site.wait_for, FONTS_REPORT, LAUNCH_TIMEOUT_SECONDS
            )

    async def test_driven_browsers_show_the_fonts_mozillas_build_shows(
        self,
    ) -> None:
        stock = await asyncio.to_thread(self.stock_report)
        driver = await self.started()
        driven = {
            "main": await self.driven_report(driver),
            "private": await self.driven_report(driver, PRIVATE_JAR),
        }
        await driver.stop()

        self.assertEqual(dict.fromkeys(MACOS_FONTS_OFF_THE_BASE_LIST, True), stock)
        for browser, report in driven.items():
            with self.subTest(browser=browser):
                self.assertEqual(stock, report)


if __name__ == "__main__":
    unittest.main()
