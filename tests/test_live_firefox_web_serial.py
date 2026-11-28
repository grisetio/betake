from __future__ import annotations

import asyncio
import json
import unittest
from pathlib import Path
from typing import Any, Final

from benchmark.engine.builds import PATCH_MANIFEST_IN_APP, find_app
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    FixtureServer,
    run_browser,
)
from tests.firefox_live_support import FirefoxCase, mozilla_app, needs_mozilla_build
from tests.live_adapter import LiveAdapter
from tests.live_engines import Engine, engine_specific, serial_live

PATCHED_FIREFOX_ISSUE: Final = "#289"
SERIAL_BLOCKED_GATE: Final = "MOZ_HEADLESS_SERIAL_BLOCKED"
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


def carries_gate(app: Path, gate: str) -> bool:
    try:
        manifest = json.loads((app / PATCH_MANIFEST_IN_APP).read_text("utf-8"))
    except (OSError, ValueError):
        return False
    listed = manifest.get("patches") if isinstance(manifest, dict) else None
    return isinstance(listed, list) and any(
        isinstance(patch, dict)
        and isinstance(patch.get("gates"), list)
        and gate in patch["gates"]
        for patch in listed
    )


@serial_live("compares Web Serial parity against Mozilla build")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=PATCHED_FIREFOX_ISSUE)
@needs_mozilla_build
class WebSerialParityTests(FirefoxCase):
    def blocks_port_requests(self) -> bool:
        return carries_gate(find_app(self.engine.browser_dir), SERIAL_BLOCKED_GATE)

    async def driven_reports(self) -> dict[str, dict[str, Any]]:
        driver = await self.started()
        driven = {
            "main": await self.driven_report(driver),
            "private": await self.driven_report(driver, PRIVATE_JAR),
        }
        await driver.stop()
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
        self, driver: LiveAdapter, jar: str | None = None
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
