from __future__ import annotations

import asyncio
import os
import signal
import time
import unittest
from pathlib import Path
from typing import Final

from tests.addon_support import FIXTURE_PATH
from tests.firefox_live_support import FirefoxAddonCase
from tests.live_adapter import AdapterError, LiveAdapter, Record
from tests.live_engines import engine_neutral, parallel_live

CONSENT_TIMEOUT = 90.0
RECOVERY_SECONDS = 60.0
POLL_SECONDS = 0.2
VARYING_PREFS = ("termsofuse.acceptedDate",)
PRIVATE_IDLE_STOP_SECONDS: Final = 1.0
PRIVATE_JAR: Final = "session"
EXTENSION_ID: Final = "driver@betake.invalid"
BROWSER_CRASHED: Final = "browser_crashed"
BROWSER_UNAVAILABLE: Final = "browser_unavailable"
NOT_FOUND: Final = "not_found"
BANNER_STATE_EXPRESSION = """() => {
  const banner = document.querySelector("#onetrust-banner-sdk");
  return banner !== null && banner.offsetHeight > 0;
}"""


def experiment_path(profile_dir: Path) -> Path:
    return profile_dir / "extensions" / f"{EXTENSION_ID}.xpi"


def private_browser(adapter: LiveAdapter) -> tuple[int, Path] | None:
    main = {str(adapter.profile_dir), str(adapter.profile_dir.resolve())}
    for record in adapter.browsers():
        tokens = record.command.split()
        profile = tokens[tokens.index("-profile") + 1]
        if profile not in main:
            return record.pid, Path(profile)
    return None


async def tab_dropped(adapter: LiveAdapter, tab_id: str) -> bool:
    try:
        await adapter.get_title(tab_id)
    except AdapterError as error:
        return error.code == NOT_FOUND
    return False


def stable_prefs(profile: Path) -> list[str]:
    return [
        line
        for line in (profile / "user.js").read_text("utf-8").splitlines()
        if not any(name in line for name in VARYING_PREFS)
    ]


@parallel_live
@engine_neutral
class FirefoxPrivateBrowserTests(FirefoxAddonCase):
    async def browsing(self) -> tuple[LiveAdapter, int, Path]:
        before = self.addon_starts()
        browsing = await self.started(
            self.adapter(
                self.config(
                    addon_paths=[str(path) for path in self.addon_paths],
                    disable_addons=False,
                    private_idle_stop_seconds=PRIVATE_IDLE_STOP_SECONDS,
                )
            )
        )
        await self.assert_addons_started(before)
        main_pid = browsing.browser_pid
        assert main_pid is not None
        return browsing, main_pid, browsing.profile_dir

    def private_browser(self, browsing: LiveAdapter) -> tuple[int, Path]:
        found = private_browser(browsing)
        self.assertIsNotNone(found, "no private browser runs")
        assert found is not None
        return found

    async def private_tab(self, browsing: LiveAdapter, url: str) -> Record:
        deadline = time.monotonic() + RECOVERY_SECONDS
        while True:
            try:
                return await browsing.create_tab(url, jar=PRIVATE_JAR)
            except AdapterError as error:
                if error.code not in {BROWSER_UNAVAILABLE, BROWSER_CRASHED}:
                    raise
                if time.monotonic() > deadline:
                    raise
            await asyncio.sleep(POLL_SECONDS)

    async def test_the_private_browser_runs_the_same_build_prefs_and_addons(
        self,
    ) -> None:
        browsing, _, main_profile = await self.browsing()
        before = self.addon_starts()

        tab = await browsing.create_tab(self.server.url(FIXTURE_PATH), jar=PRIVATE_JAR)
        await self.assert_addons_started(before)
        self.assertTrue(
            await asyncio.to_thread(
                self.server.wait_for_consent, "saved", CONSENT_TIMEOUT
            ),
            "the private tab's banner was not answered",
        )
        self.assertIs(
            False,
            await browsing.run_page_script(tab.tab_id, BANNER_STATE_EXPRESSION),
        )
        _, profile = self.private_browser(browsing)
        scratch = profile.parent
        self.assertFalse(scratch.resolve().is_relative_to(self.root.resolve()))
        self.assertEqual(
            sorted(entry.name for entry in (main_profile / "extensions").iterdir()),
            sorted(entry.name for entry in (profile / "extensions").iterdir()),
        )
        self.assertTrue(experiment_path(profile).is_file())
        self.assertEqual(stable_prefs(main_profile), stable_prefs(profile))
        self.assertEqual(
            ["/addon/consent-onboarding?rejected=true"] * 2,
            self.server.requests("/addon/consent-onboarding"),
        )

    async def test_a_failed_private_browser_leaves_the_signed_in_browser_running(
        self,
    ) -> None:
        browsing, main_pid, _ = await self.browsing()
        signed_in = await browsing.create_tab(self.server.url("/signed-in"))
        first = await self.private_tab(browsing, self.server.url("/private"))
        private_pid, profile = self.private_browser(browsing)
        scratch = profile.parent

        os.kill(private_pid, signal.SIGKILL)
        with self.assertRaises(AdapterError) as failed:
            await browsing.get_title(first.tab_id)
        self.assertEqual(BROWSER_CRASHED, failed.exception.code)

        deadline = time.monotonic() + RECOVERY_SECONDS
        while not await tab_dropped(browsing, first.tab_id) or scratch.exists():
            self.assertLess(time.monotonic(), deadline, "the private tab was kept")
            await asyncio.sleep(POLL_SECONDS)
        self.assertEqual(main_pid, browsing.browser_pid)
        self.assertEqual(
            self.server.url("/signed-in"), await browsing.get_url(signed_in.tab_id)
        )

        second = await self.private_tab(browsing, self.server.url("/private"))
        self.assertNotEqual(private_pid, self.private_browser(browsing)[0])
        self.assertEqual(main_pid, browsing.browser_pid)
        self.assertEqual(
            self.server.url("/private"), await browsing.get_url(second.tab_id)
        )


if __name__ == "__main__":
    unittest.main()
