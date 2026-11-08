from __future__ import annotations

import asyncio
import json
import os
import tempfile
import unittest
from pathlib import Path
from typing import Final
from urllib.parse import parse_qs, urlsplit

from live_web.ublock_policy import PHISHING_FILTER_LIST
from tests.addon_support import (
    PHISHING_LIST_PATH,
    UBLOCK_PATH_ENV,
    RecordingServer,
    instrumented_ublock,
)
from tests.live_engines import (
    BrowsingSettings,
    Engine,
    LiveEngineCase,
    engine_specific,
    release_tree_acls,
)

CAMOUFOX_REPLACEMENT: Final = "#289"
STARTUP_TIMEOUT = 240.0
LISTS_REPORT = "/addon/lists"
LOOPBACK_PAGE = "/page"


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
class PhishingListTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        source = os.environ.get(UBLOCK_PATH_ENV)
        if not source:
            raise RuntimeError(f"set {UBLOCK_PATH_ENV} to an unpacked uBlock Origin")
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.addCleanup(release_tree_acls, self.root)
        self.addCleanup(self.assert_no_browser_left, self.root)
        self.server = RecordingServer()
        self.addCleanup(self.server.close)
        self.ublock = instrumented_ublock(
            Path(source), self.root / "ublock", self.server.origin
        )
        self.profile_dir = self.root / "profile"
        self.engine.prepare_profile(self.profile_dir)

    async def wait_for(self, prefix: str) -> bool:
        return await asyncio.to_thread(
            self.server.wait_for_count, prefix, 1, STARTUP_TIMEOUT
        )

    async def test_uBO_selects_the_phishing_list_on_top_of_its_shipped_defaults(
        self,
    ) -> None:
        driver = self.engine.browsing(
            BrowsingSettings(
                profile_dir=self.profile_dir,
                profile_authority_path=self.root / "profile-authority.json",
                ignore_https_errors=False,
                disable_addons=False,
                idle_stop_seconds=0,
                addon_paths=(self.ublock,),
            )
        )
        await driver.start()
        self.addAsyncCleanup(driver.stop)
        await driver.create_tab(self.server.url(LOOPBACK_PAGE))

        self.assertTrue(await self.wait_for(LISTS_REPORT), "uBO reported no lists")
        (path,) = self.server.requests(LISTS_REPORT)
        report = {
            name: json.loads(values[0])
            for name, values in parse_qs(urlsplit(path).query).items()
        }
        self.assertNotIn(PHISHING_FILTER_LIST, report["defaults"])
        self.assertCountEqual(
            [*report["defaults"], PHISHING_FILTER_LIST], report["selected"]
        )
        self.assertEqual([], report["changed"])
        self.assertTrue(
            await self.wait_for(PHISHING_LIST_PATH),
            "uBO did not load the phishing list from loopback",
        )
        self.assertEqual(1, self.server.count(LOOPBACK_PAGE))


if __name__ == "__main__":
    unittest.main()
