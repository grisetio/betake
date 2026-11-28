from __future__ import annotations

import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from typing import cast

from tests.live_engines import parallel_live, public_target
from tests.live_support import LiveHarness
from tests.search_engines import SEARCH_ENGINES, SearchEngine

PUBLIC_ENV = "BETAKE_PUBLIC_SEARCH"
QUERY = "python programming language"
PUBLIC_CHECK_TIMEOUT = "90s"


@parallel_live
@public_target(PUBLIC_ENV)
class PublicSearchEngineTests(LiveHarness, unittest.TestCase):
    @contextmanager
    def only(self, engine: SearchEngine) -> Iterator[str]:
        self.search_engines = {
            engine.name: {"host": engine.host, "url_template": engine.url_template}
        }
        with self.broker():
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
