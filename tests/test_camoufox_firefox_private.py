from __future__ import annotations

import asyncio
import os
import signal
import time
import unittest
from pathlib import Path
from typing import cast

from live_web.driver import DriverTab
from live_web.firefox_driver import FirefoxDriver, experiment_path
from live_web.firefox_private import PrivateFirefoxDriver
from live_web.private_browsing import PrivateBrowsing, firefox_browsing
from live_web.protocol import ProtocolError
from live_web.protocol.errors import BROWSER_CRASHED, BROWSER_UNAVAILABLE
from tests.addon_support import FIXTURE_PATH
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxAddonCase
from tests.live_engines import engine_specific

CAMOUFOX_PRIVATE_TESTS = "tests.test_private_camoufox_driver.PrivateCamoufoxDriverTests"
CONSENT_TIMEOUT = 90.0
RECOVERY_SECONDS = 60.0
POLL_SECONDS = 0.2
VARYING_PREFS = ("termsofuse.acceptedDate",)
BANNER_STATE_EXPRESSION = """() => {
  const banner = document.querySelector("#onetrust-banner-sdk");
  return banner !== null && banner.offsetHeight > 0;
}"""


def stable_prefs(profile: Path) -> list[str]:
    return [
        line
        for line in (profile / "user.js").read_text("utf-8").splitlines()
        if not any(name in line for name in VARYING_PREFS)
    ]


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_PRIVATE_TESTS)
class FirefoxPrivateBrowserTests(FirefoxAddonCase):
    async def browsing(
        self,
    ) -> tuple[PrivateBrowsing, FirefoxDriver, PrivateFirefoxDriver]:
        before = self.addon_starts()
        browsing = firefox_browsing(self.addon_config(), idle_stop_seconds=1.0)
        await browsing.start()
        self.addAsyncCleanup(browsing.stop)
        await self.assert_addons_started(before)
        return (
            browsing,
            cast("FirefoxDriver", browsing._main),
            cast("PrivateFirefoxDriver", browsing._private),
        )

    async def private_tab(self, browsing: PrivateBrowsing, url: str) -> DriverTab:
        deadline = time.monotonic() + RECOVERY_SECONDS
        while True:
            try:
                return await browsing.create_tab(url, jar="session")
            except ProtocolError as error:
                if error.code not in {BROWSER_UNAVAILABLE, BROWSER_CRASHED}:
                    raise
                if time.monotonic() > deadline:
                    raise
            await asyncio.sleep(POLL_SECONDS)

    async def test_the_private_browser_runs_the_same_build_prefs_and_addons(
        self,
    ) -> None:
        browsing, main, private = await self.browsing()
        before = self.addon_starts()

        tab = await browsing.create_tab(self.server.url(FIXTURE_PATH), jar="session")
        await self.assert_addons_started(before)
        self.assertTrue(
            await asyncio.to_thread(
                self.server.wait_for_consent, "saved", CONSENT_TIMEOUT
            ),
            "the private tab's banner was not answered",
        )
        self.assertIs(
            False, await browsing.run_page_script(tab.tab_id, BANNER_STATE_EXPRESSION)
        )
        self.assertTrue(browsing.is_private(tab.tab_id))

        scratch = private.scratch
        assert scratch is not None
        profile = private._config.profile_dir
        self.assertFalse(scratch.resolve().is_relative_to(self.root.resolve()))
        self.assertEqual(
            sorted(
                entry.name
                for entry in (main._config.profile_dir / "extensions").iterdir()
            ),
            sorted(entry.name for entry in (profile / "extensions").iterdir()),
        )
        self.assertTrue(experiment_path(profile).is_file())
        self.assertEqual(stable_prefs(main._config.profile_dir), stable_prefs(profile))
        self.assertEqual(
            ["/addon/consent-onboarding?rejected=true"] * 2,
            self.server.requests("/addon/consent-onboarding"),
        )

    async def test_a_failed_private_browser_leaves_the_signed_in_browser_running(
        self,
    ) -> None:
        browsing, main, private = await self.browsing()
        signed_in = await browsing.create_tab(self.server.url("/signed-in"))
        main_pid = main.browser_pid
        first = await self.private_tab(browsing, self.server.url("/private"))
        private_pid = private.browser_pid
        scratch = private.scratch
        assert private_pid is not None and scratch is not None

        os.kill(private_pid, signal.SIGKILL)
        with self.assertRaises(ProtocolError) as failed:
            await browsing.get_title(first.tab_id)
        self.assertEqual(BROWSER_CRASHED, failed.exception.code)

        deadline = time.monotonic() + RECOVERY_SECONDS
        while browsing.is_private(first.tab_id) or scratch.exists():
            self.assertLess(time.monotonic(), deadline, "the private tab was kept")
            await asyncio.sleep(POLL_SECONDS)
        self.assertEqual(main_pid, main.browser_pid)
        self.assertEqual(
            self.server.url("/signed-in"), await browsing.get_url(signed_in.tab_id)
        )

        second = await self.private_tab(browsing, self.server.url("/private"))
        self.assertNotEqual(private_pid, private.browser_pid)
        self.assertEqual(main_pid, main.browser_pid)
        self.assertEqual(
            self.server.url("/private"), await browsing.get_url(second.tab_id)
        )


if __name__ == "__main__":
    unittest.main()
