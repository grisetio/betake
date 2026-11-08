from __future__ import annotations

import asyncio
import unittest
from typing import Any, Final

from live_web.firefox_driver import FirefoxDriver, find_app
from live_web.firefox_private import PrivateFirefoxDriver
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    FixtureServer,
    run_browser,
)
from tests.firefox_live_support import FirefoxCase, mozilla_app
from tests.live_engines import Engine, engine_specific

CAMOUFOX_REPLACEMENT: Final = "#289"
WEB_SERIAL_PAGE: Final = "web-serial.html"
WEB_SERIAL_REPORT: Final = "web-serial"
PRIVATE_JAR: Final = "web-serial"
EXPOSED: Final = {
    "secure": True,
    "navigatorSerial": True,
    "navigatorPrototypeSerial": True,
    "serialType": "function",
    "serialPortType": "function",
    "serialInstance": True,
}


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
class WebSerialParityTests(FirefoxCase):
    def stock_report(self) -> dict[str, Any]:
        result = run_browser(
            mozilla_app(find_app(self.engine.browser_dir)),
            variables={},
            page=WEB_SERIAL_PAGE,
            wait_for=WEB_SERIAL_REPORT,
            steps=None,
        )
        return result.reports[WEB_SERIAL_REPORT]

    async def driven_report(
        self, driver: FirefoxDriver, jar: str | None = None
    ) -> dict[str, Any]:
        with FixtureServer() as site:
            await driver.create_tab(f"{site.base_url}/{WEB_SERIAL_PAGE}", jar=jar)
            return await asyncio.to_thread(
                site.wait_for, WEB_SERIAL_REPORT, LAUNCH_TIMEOUT_SECONDS
            )

    async def test_driven_browsers_expose_web_serial_as_mozillas_build_does(
        self,
    ) -> None:
        stock = await asyncio.to_thread(self.stock_report)
        config = self.config()
        main = await self.started(FirefoxDriver(config))
        private = await self.started(PrivateFirefoxDriver(config))
        driven = {
            "main": await self.driven_report(main),
            "private": await self.driven_report(private, PRIVATE_JAR),
        }
        await private.stop()
        await main.stop()

        self.assertEqual({"window": EXPOSED, "worker": EXPOSED}, stock)
        for browser, report in driven.items():
            with self.subTest(browser=browser):
                self.assertEqual(stock, report)


if __name__ == "__main__":
    unittest.main()
