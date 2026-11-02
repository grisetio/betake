from __future__ import annotations

import asyncio
import unittest
from typing import cast

from live_web.driver import LoadState
from live_web.firefox_driver import FirefoxDriver
from tests.addon_support import FIXTURE_PATH, NON_ESSENTIAL_CATEGORIES
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxAddonCase
from tests.live_engines import engine_specific

CAMOUFOX_CONSENT_TESTS = "tests.test_camoufox_consent.CamoufoxConsentTests"
CAMOUFOX_LIFECYCLE_TESTS = (
    "tests.test_camoufox_addon_lifecycle.CamoufoxAddonLifecycleTests"
)
PAGES_PER_PROCESS = 16
CONSENT_TIMEOUT = 90.0
ONBOARDING_TIMEOUT = 30.0
DISABLED_OBSERVATION_SECONDS = 10.0
CENSUS_SETTLE_SECONDS = 1.0
BANNER_STATE_EXPRESSION = """() => {
  const banner = document.querySelector("#onetrust-banner-sdk");
  return banner !== null && banner.offsetHeight > 0;
}"""


async def windows(driver: FirefoxDriver) -> int:
    ping = cast("dict[str, int]", await driver._call("ping"))
    return ping["windows"]


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_CONSENT_TESTS)
class FirefoxConsentTests(FirefoxAddonCase):
    async def answered(self) -> bool:
        return await asyncio.to_thread(
            self.server.wait_for_consent, "saved", CONSENT_TIMEOUT
        )

    async def test_banner_is_rejected_and_recorded_without_agent_action(self) -> None:
        driver = await self.launched(self.addon_config())
        tab = await driver.create_tab(self.server.url(FIXTURE_PATH))

        self.assertTrue(await self.answered(), "the banner was not answered")
        self.assertIs(
            False, await driver.run_page_script(tab.tab_id, BANNER_STATE_EXPRESSION)
        )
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

    async def test_no_addon_tab_or_window_after_launch_and_fixture(self) -> None:
        driver = await self.launched(self.addon_config())
        self.assertTrue(
            await self.wait_for("/addon/consent-onboarding", 1, ONBOARDING_TIMEOUT),
            "the add-on did not attempt its onboarding tab",
        )
        self.assertEqual(
            ["/addon/consent-onboarding?rejected=true"],
            self.server.requests("/addon/consent-onboarding"),
        )
        before = await windows(driver)
        self.assertEqual([], self.server.requests("/addon/tab-created"))
        self.assertEqual([], self.server.requests("/addon/window-created"))

        await driver.create_tab(self.server.url(FIXTURE_PATH))
        self.assertTrue(await self.answered())
        await asyncio.sleep(CENSUS_SETTLE_SECONDS)

        self.assertEqual(before + 1, await windows(driver))
        self.assertEqual(1, self.server.count("/addon/tab-created"))
        self.assertEqual(1, self.server.count("/addon/window-created"))
        self.assertEqual(
            f"/addon/census?tabs={before + 1}&windows={before + 1}",
            self.server.requests("/addon/census")[-1],
        )

    async def test_disabled_addons_start_neither_addon_and_leave_the_banner(
        self,
    ) -> None:
        driver = FirefoxDriver(self.addon_config(disable_addons=True))
        await driver.start()
        self.addAsyncCleanup(driver.stop)
        tab = await driver.create_tab(self.server.url(FIXTURE_PATH))
        await asyncio.sleep(DISABLED_OBSERVATION_SECONDS)

        self.assertIs(
            True, await driver.run_page_script(tab.tab_id, BANNER_STATE_EXPRESSION)
        )
        self.assertEqual([], self.server.requests("/addon/"))
        self.assertEqual([], self.server.consents("saved"))
        self.assertEqual(1, len(self.server.consents("presented")))


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_LIFECYCLE_TESTS)
class FirefoxAddonLifecycleTests(FirefoxAddonCase):
    async def navigate(self, driver: FirefoxDriver, tab_id: str, path: str) -> None:
        hits = self.server.count(path)
        tab = await driver.navigate(
            tab_id, self.server.url(path), wait_until=LoadState.DOM_CONTENT_LOADED
        )
        self.assertEqual(self.server.url(path), tab.url)
        self.assertEqual(hits + 1, self.server.count(path), path)

    async def test_each_addon_starts_once_per_browser_process_across_page_lifecycle(
        self,
    ) -> None:
        config = self.addon_config()
        driver = await self.launched(config)
        opened: list[str] = []
        for index in range(PAGES_PER_PROCESS):
            opened.append((await driver.create_tab()).tab_id)
            if index % 2 == 1:
                await self.navigate(driver, opened[-1], f"/navigation/{index // 2}")
        for tab_id in opened[:-1]:
            await driver.close_tab(tab_id)
        await self.navigate(driver, opened[-1], "/navigation/after-close")
        self.assertEqual(1, self.server.count("/addon/start"))
        self.assertEqual(1, self.server.count("/addon/ready"))
        self.assertEqual(1, self.server.count("/addon/consent-start"))
        await driver.stop()

        relaunched = await self.launched(config)
        tab = await relaunched.create_tab()
        await self.navigate(relaunched, tab.tab_id, "/navigation/relaunch")
        self.assertEqual(2, self.server.count("/addon/start"))
        self.assertEqual(2, self.server.count("/addon/ready"))
        self.assertEqual(2, self.server.count("/addon/consent-start"))


if __name__ == "__main__":
    unittest.main()
