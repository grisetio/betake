from __future__ import annotations

import asyncio
import os
import tempfile
import unittest
from pathlib import Path
from typing import TYPE_CHECKING, cast

from live_web.camoufox_driver import (
    AsyncCamoufoxTransport,
    CamoufoxContext,
    CamoufoxLaunch,
    CamoufoxPage,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.addon_support import (
    CONSENT_O_MATIC_PATH_ENV,
    UBLOCK_PATH_ENV,
    RecordingServer,
    instrumented_consent_addon,
    instrumented_ublock,
)
from tests.camoufox_live_support import BROWSER_DIR_ENV, SMOKE_ENV

if TYPE_CHECKING:
    from playwright.async_api import Response

PAGES_PER_PROCESS = 16
NAVIGATION_TIMEOUT_MS = 20_000
STARTUP_TIMEOUT = 240.0


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1",
    f"set {SMOKE_ENV}=1 to run the live Camoufox add-on lifecycle test",
)
class CamoufoxAddonLifecycleTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        browser_value = os.environ.get(BROWSER_DIR_ENV)
        ublock_value = os.environ.get(UBLOCK_PATH_ENV)
        consent_value = os.environ.get(CONSENT_O_MATIC_PATH_ENV)
        if browser_value is None:
            raise RuntimeError(f"set {BROWSER_DIR_ENV} to `uv run camoufox path`")
        if ublock_value is None:
            raise RuntimeError(f"set {UBLOCK_PATH_ENV} to an unpacked uBlock Origin")
        if consent_value is None:
            raise RuntimeError(
                f"set {CONSENT_O_MATIC_PATH_ENV} to an unpacked Consent-O-Matic"
            )
        self.browser_dir = Path(browser_value)
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.server = RecordingServer()
        self.addon_paths = (
            instrumented_ublock(
                Path(ublock_value), self.root / "ublock", self.server.origin
            ),
            instrumented_consent_addon(
                Path(consent_value), self.root / "consent", self.server.origin
            ),
        )
        self.profile_dir = self.root / "profile"
        self.identity = create_or_load_identity(self.profile_dir / "identity.json")

    def tearDown(self) -> None:
        self.server.close()
        self._temporary.cleanup()

    def launch(self) -> CamoufoxLaunch:
        build = read_browser_build(self.browser_dir)
        return CamoufoxLaunch(
            executable_path=executable_path(self.browser_dir),
            user_data_dir=self.profile_dir,
            identity=self.identity,
            firefox_version=int(build.partition(".")[0]),
            addon_paths=self.addon_paths,
        )

    async def navigate(self, page: CamoufoxPage, path: str) -> None:
        hits = self.server.count(path)
        response = cast(
            "Response | None",
            await page.goto(
                self.server.url(path), wait_until="load", timeout=NAVIGATION_TIMEOUT_MS
            ),
        )
        assert response is not None
        self.assertEqual(200, response.status, path)
        self.assertEqual(hits + 1, self.server.count(path), path)

    async def start_browser_process(
        self,
    ) -> tuple[AsyncCamoufoxTransport, CamoufoxContext]:
        starts = self.server.count("/addon/start")
        ready = self.server.count("/addon/ready")
        consent_starts = self.server.count("/addon/consent-start")
        transport = AsyncCamoufoxTransport()
        context = await transport.launch(self.launch())
        self.assertTrue(
            await asyncio.to_thread(
                self.server.wait_for_count,
                "/addon/ready",
                ready + 1,
                STARTUP_TIMEOUT,
            ),
            "uBlock Origin did not finish starting",
        )
        self.assertTrue(
            await asyncio.to_thread(
                self.server.wait_for_count,
                "/addon/consent-start",
                consent_starts + 1,
                STARTUP_TIMEOUT,
            ),
            "Consent-O-Matic did not start",
        )
        self.assertEqual(consent_starts + 1, self.server.count("/addon/consent-start"))
        self.assertEqual(starts + 1, self.server.count("/addon/start"))
        self.assertEqual(
            ready + 1, self.server.count("/addon/ready?filtering=true"), "inactive"
        )
        return transport, context

    async def test_each_addon_starts_once_per_browser_process_across_page_lifecycle(
        self,
    ) -> None:
        transport, context = await self.start_browser_process()
        try:
            opened: list[CamoufoxPage] = []
            for index in range(PAGES_PER_PROCESS):
                opened.append(await context.new_page())
                if index % 2 == 1:
                    await self.navigate(opened[-1], f"/navigation/{index // 2}")
            for page in opened[:-1]:
                await page.close()
            await self.navigate(opened[-1], "/navigation/after-close")
            self.assertEqual(1, self.server.count("/addon/start"))
            self.assertEqual(1, self.server.count("/addon/ready"))
            self.assertEqual(1, self.server.count("/addon/consent-start"))
        finally:
            await transport.shutdown(context)

        transport, context = await self.start_browser_process()
        try:
            page = await context.new_page()
            await self.navigate(page, "/navigation/relaunch")
            self.assertEqual(2, self.server.count("/addon/start"))
            self.assertEqual(2, self.server.count("/addon/ready"))
            self.assertEqual(2, self.server.count("/addon/consent-start"))
        finally:
            await transport.shutdown(context)


if __name__ == "__main__":
    unittest.main()
