from __future__ import annotations

import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import replace
from typing import cast

from betake.registry import SEARCH_ENGINES, SearchEngine
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import public_target

PUBLIC_ENV = "BETAKE_PUBLIC_SEARCH"
QUERY = "python programming language"
PUBLIC_CHECK_TIMEOUT = "90s"


@public_target(PUBLIC_ENV)
class PublicSearchEngineTests(InProcessLiveHarness, unittest.TestCase):
    @contextmanager
    def only(self, engine: SearchEngine) -> Iterator[str]:
        self.search_engines = (replace(engine),)
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            yield self.session_name()

    def check(self, name: str) -> None:
        engine = next(item for item in SEARCH_ENGINES if item.name == name)
        with self.only(engine) as session:
            result = self.session_result(
                session, "search", QUERY, "--timeout", PUBLIC_CHECK_TIMEOUT
            )
        self.assertEqual(name, result["engine"], result)
        results = cast("list[dict[str, str]]", result["results"])
        self.assertGreaterEqual(len(results), 3, result)
        for item in results:
            self.assertRegex(item["url"], r"^https?://")
            self.assertNotIn(engine.host, item["url"].split("/")[2])
            self.assertTrue(item["title"])

    def test_duckduckgo(self) -> None:
        self.check("duckduckgo")

    def test_bing(self) -> None:
        self.check("bing")


if __name__ == "__main__":
    unittest.main()
