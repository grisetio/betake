from __future__ import annotations

import asyncio
import unittest
from typing import Any, Final

from betake.firefox_driver import (
    SERIAL_BLOCKED_GATE,
    FirefoxDriver,
    find_app,
    read_patch_manifest,
)
from betake.firefox_handoff import carries_gate
from betake.firefox_private import PrivateFirefoxDriver
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    FixtureServer,
    run_browser,
)
from tests.firefox_live_support import FirefoxCase, mozilla_app, needs_mozilla_build
from tests.live_engines import Engine, engine_specific, serial_live

PATCHED_FIREFOX_ISSUE: Final = "#289"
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


@serial_live("compares Web Serial parity against Mozilla build")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=PATCHED_FIREFOX_ISSUE)
@needs_mozilla_build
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

    async def test_driven_browsers_expose_web_serial_only_where_port_requests_are_blocked(
        self,
    ) -> None:
        if self.blocks_port_requests():
            expected = await asyncio.to_thread(self.stock_report)
            self.assertEqual({"window": EXPOSED, "worker": EXPOSED}, expected)
        else:
            expected = {"window": ABSENT, "worker": ABSENT}
        driven = await self.driven_reports()

        for browser, report in driven.items():
            with self.subTest(browser=browser):
                self.assertEqual(expected, report)


if __name__ == "__main__":
    unittest.main()
