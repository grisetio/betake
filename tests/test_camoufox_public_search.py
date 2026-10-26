from __future__ import annotations

import os
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import replace

from live_web.registry import SEARCH_ENGINES, SearchEngine
from tests.broker_test_support import RunningBroker, seed_credential_file
from tests.camoufox_live_support import SMOKE_ENV, CamoufoxLiveHarness

PUBLIC_ENV = "LIVE_WEB_PUBLIC_SEARCH"
QUERY = "python programming language"
PUBLIC_CHECK_TIMEOUT = "90s"


@unittest.skipUnless(
    os.environ.get(SMOKE_ENV) == "1" and os.environ.get(PUBLIC_ENV) == "1",
    f"set {SMOKE_ENV}=1 and {PUBLIC_ENV}=1 to search the public engines once each",
)
class PublicSearchEngineTests(CamoufoxLiveHarness, unittest.TestCase):
    @contextmanager
    def only(self, engine: SearchEngine) -> Iterator[str]:
        self.search_engines = (replace(engine),)
        admin_path = seed_credential_file(
            self.root / "admin.credential", self.admin_credential
        )
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser(admin_path)
            yield self.session_name()

    def check(self, name: str) -> None:
        engine = next(item for item in SEARCH_ENGINES if item.name == name)
        with self.only(engine) as session:
            result = self.session_result(
                session, "search", QUERY, "--timeout", PUBLIC_CHECK_TIMEOUT
            )
        self.assertEqual(name, result["engine"], result)
        results = result["results"]
        self.assertGreaterEqual(len(results), 3, result)
        for item in results:
            self.assertRegex(item["url"], r"^https?://")
            self.assertNotIn(engine.host, item["url"].split("/")[2])
            self.assertTrue(item["title"])

    def test_duckduckgo(self) -> None:
        self.check("duckduckgo")

    def test_google(self) -> None:
        self.check("google")

    def test_bing(self) -> None:
        self.check("bing")


if __name__ == "__main__":
    unittest.main()
