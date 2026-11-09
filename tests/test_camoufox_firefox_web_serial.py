from __future__ import annotations

import asyncio
import unittest
from typing import Any, Final

from live_web.firefox_driver import (
    SERIAL_BLOCKED_GATE,
    FirefoxDriver,
    find_app,
    read_patch_manifest,
)
from live_web.firefox_handoff import carries_gate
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
ABSENT: Final = {
    "secure": True,
    "navigatorSerial": False,
    "navigatorPrototypeSerial": False,
    "serialType": "undefined",
    "serialPortType": "undefined",
    "serialInstance": False,
}
BLOCKS_PORT_REQUESTS: Final = "the build carries the Web Serial block patch"
CANNOT_BLOCK_PORT_REQUESTS: Final = "the build lacks the Web Serial block patch"


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
class WebSerialParityTests(FirefoxCase):
    def blocks_port_requests(self) -> bool:
        return carries_gate(
            read_patch_manifest(find_app(self.engine.browser_dir)),
            SERIAL_BLOCKED_GATE,
        )

    async def driven_reports(self) -> dict[str, dict[str, Any]]:
        config = self.config()
        main = await self.started(FirefoxDriver(config))
        private = await self.started(PrivateFirefoxDriver(config))
        driven = {
            "main": await self.driven_report(main),
            "private": await self.driven_report(private, PRIVATE_JAR),
        }
        await private.stop()
        await main.stop()
        return driven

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
        if not self.blocks_port_requests():
            self.skipTest(CANNOT_BLOCK_PORT_REQUESTS)
        stock = await asyncio.to_thread(self.stock_report)
        driven = await self.driven_reports()

        self.assertEqual({"window": EXPOSED, "worker": EXPOSED}, stock)
        for browser, report in driven.items():
            with self.subTest(browser=browser):
                self.assertEqual(stock, report)

    async def test_a_build_that_cannot_block_port_requests_keeps_web_serial_off(
        self,
    ) -> None:
        if self.blocks_port_requests():
            self.skipTest(BLOCKS_PORT_REQUESTS)
        driven = await self.driven_reports()

        for browser, report in driven.items():
            with self.subTest(browser=browser):
                self.assertEqual({"window": ABSENT, "worker": ABSENT}, report)


if __name__ == "__main__":
    unittest.main()
