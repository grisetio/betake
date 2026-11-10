from __future__ import annotations

import asyncio
import os
import tempfile
import unittest
from pathlib import Path

from live_web.camoufox_driver import (
    AsyncCamoufoxTransport,
    CamoufoxContext,
    CamoufoxLaunch,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.addon_support import (
    CONSENT_O_MATIC_PATH_ENV,
    FIXTURE_PATH,
    NON_ESSENTIAL_CATEGORIES,
    UBLOCK_PATH_ENV,
    RecordingServer,
    instrumented_consent_addon,
    instrumented_ublock,
)
from tests.live_engines import Engine, LiveEngineCase, engine_specific

FIREFOX_CONSENT_TESTS = "tests.test_camoufox_firefox_addons.FirefoxConsentTests"
STARTUP_TIMEOUT = 240.0
CONSENT_TIMEOUT = 90.0
DISABLED_OBSERVATION_SECONDS = 10.0
BANNER_STATE_EXPRESSION = """() => {
  const banner = document.querySelector("#onetrust-banner-sdk");
  return banner !== null && banner.offsetHeight > 0;
}"""


@engine_specific(Engine.CAMOUFOX, covered_by=FIREFOX_CONSENT_TESTS)
class CamoufoxConsentTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        values = {
            name: os.environ.get(name)
            for name in (UBLOCK_PATH_ENV, CONSENT_O_MATIC_PATH_ENV)
        }
        for name, value in values.items():
            if value is None:
                raise RuntimeError(f"set {name}")
        self.browser_dir = self.engine.browser_dir
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.server = RecordingServer()
        self.addon_paths = (
            instrumented_ublock(
                Path(values[UBLOCK_PATH_ENV] or ""),
                self.root / "ublock",
                self.server.origin,
            ),
            instrumented_consent_addon(
                Path(values[CONSENT_O_MATIC_PATH_ENV] or ""),
                self.root / "consent",
                self.server.origin,
            ),
        )
        self.profile_dir = self.root / "profile"
        self.identity = create_or_load_identity(self.profile_dir / "identity.json")

    def tearDown(self) -> None:
        self.server.close()
        self._temporary.cleanup()

    def launch(self, *, disable_addons: bool = False) -> CamoufoxLaunch:
        build = read_browser_build(self.browser_dir)
        return CamoufoxLaunch(
            executable_path=executable_path(self.browser_dir),
            user_data_dir=self.profile_dir,
            identity=self.identity,
            firefox_version=int(build.partition(".")[0]),
            addon_paths=self.addon_paths,
            disable_addons=disable_addons,
        )

    async def start_browser(self) -> tuple[AsyncCamoufoxTransport, CamoufoxContext]:
        transport = AsyncCamoufoxTransport()
        context = await transport.launch(self.launch())
        for prefix in ("/addon/ready", "/addon/consent-start"):
            self.assertTrue(
                await asyncio.to_thread(
                    self.server.wait_for_count, prefix, 1, STARTUP_TIMEOUT
                ),
                prefix,
            )
        return transport, context

    async def load_fixture(self, context: CamoufoxContext) -> None:
        (page,) = context.pages
        await page.goto(self.server.url(FIXTURE_PATH), wait_until="load")

    async def test_banner_is_rejected_and_recorded_without_agent_action(self) -> None:
        transport, context = await self.start_browser()
        try:
            await self.load_fixture(context)
            self.assertTrue(
                await asyncio.to_thread(
                    self.server.wait_for_consent, "saved", CONSENT_TIMEOUT
                ),
                "the banner was not answered",
            )
            (page,) = context.pages
            self.assertIs(False, await page.evaluate(BANNER_STATE_EXPRESSION))
        finally:
            await transport.shutdown(context)

        (presented,) = self.server.consents("presented")
        self.assertEqual(
            {"necessary": True, **dict.fromkeys(NON_ESSENTIAL_CATEGORIES, True)},
            presented["categories"],
        )
        (saved,) = self.server.consents("saved")
        self.assertEqual(
            {"necessary": True, **dict.fromkeys(NON_ESSENTIAL_CATEGORIES, False)},
            saved["categories"],
        )

    async def test_no_extra_tab_or_window_after_launch_and_fixture(self) -> None:
        transport, context = await self.start_browser()
        try:
            self.assertTrue(
                await asyncio.to_thread(
                    self.server.wait_for_count, "/addon/consent-onboarding", 1, 30.0
                ),
                "the add-on did not attempt its onboarding tab",
            )
            self.assertEqual(
                ["/addon/consent-onboarding?rejected=true"],
                self.server.requests("/addon/consent-onboarding"),
            )
            self.assertEqual(1, len(context.pages))
            await self.load_fixture(context)
            self.assertTrue(
                await asyncio.to_thread(
                    self.server.wait_for_consent, "saved", CONSENT_TIMEOUT
                )
            )
            self.assertEqual(1, len(context.pages))
        finally:
            await transport.shutdown(context)

        self.assertEqual([], self.server.requests("/addon/tab-created"))
        self.assertEqual([], self.server.requests("/addon/window-created"))
        self.assertEqual(
            {"/addon/census?tabs=1&windows=1"},
            set(self.server.requests("/addon/census")),
        )

    async def test_disabled_addons_start_neither_addon_and_leave_the_banner(
        self,
    ) -> None:
        transport = AsyncCamoufoxTransport()
        context = await transport.launch(self.launch(disable_addons=True))
        try:
            await self.load_fixture(context)
            await asyncio.sleep(DISABLED_OBSERVATION_SECONDS)
            (page,) = context.pages
            self.assertIs(True, await page.evaluate(BANNER_STATE_EXPRESSION))
        finally:
            await transport.shutdown(context)

        self.assertEqual([], self.server.requests("/addon/"))
        self.assertEqual([], self.server.consents("saved"))
        self.assertEqual(1, len(self.server.consents("presented")))


if __name__ == "__main__":
    unittest.main()
