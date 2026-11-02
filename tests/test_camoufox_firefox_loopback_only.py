from __future__ import annotations

import asyncio
import contextlib
import unittest

from live_web.driver import LoadState
from live_web.protocol import ProtocolError
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase, FixtureServer
from tests.live_engines import engine_specific
from tests.outside_requests import outside_requests

CAMOUFOX_MEASUREMENT = "#340"
IDLE_SECONDS = 45.0
IDLE_NAVIGATIONS = 5


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_MEASUREMENT)
class FirefoxLoopbackOnlyTests(FirefoxCase):
    async def test_a_page_off_loopback_reaches_only_the_recording_proxy(self) -> None:
        driver = await self.started()
        outside_requests().take()

        for url in ("http://outside.invalid/", "https://outside.invalid/"):
            with contextlib.suppress(ProtocolError):
                await driver.create_tab(url)

        self.assertEqual(
            {("GET", "outside.invalid"), ("CONNECT", "outside.invalid:443")},
            {(request.method, request.host) for request in outside_requests().take()},
        )

    async def test_background_services_stay_on_loopback_while_pages_load(
        self,
    ) -> None:
        with FixtureServer() as server:
            driver = await self.started()
            tab = await driver.create_tab(server.url)
            for number in range(IDLE_NAVIGATIONS):
                await asyncio.sleep(IDLE_SECONDS / IDLE_NAVIGATIONS)
                await driver.navigate(
                    tab.tab_id,
                    f"{server.url}?{number}",
                    wait_until=LoadState.DOM_CONTENT_LOADED,
                )

        self.assertEqual((), outside_requests().take())


if __name__ == "__main__":
    unittest.main()
