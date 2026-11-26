from __future__ import annotations

import itertools
import unittest
from datetime import UTC, datetime, timedelta
from typing import cast
from urllib.parse import urlsplit

from tests.broker_client import (
    error_of,
    open_command_request,
    receive_message,
)
from tests.broker_test_support import (
    RunningBroker,
)
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral, parallel_live


@parallel_live
@engine_neutral
class LiveCraftedAddressTests(InProcessLiveHarness, unittest.TestCase):
    journaled = True
    challenge_wait_seconds = 2.0
    request_ids = itertools.count()

    def setUp(self) -> None:
        super().setUp()
        self.now = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
        self.wall_clock = lambda: self.now

    def wire_rejection(self, session: str, url: str) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"crafted-{next(self.request_ids)}",
            operation="page.open",
            arguments={"url": url},
        ) as connection:
            rejected = receive_message(connection)
        self.assertEqual("error", rejected["type"], rejected)
        return error_of(rejected)

    def test_an_open_loopback_breaker_refuses_every_crafted_spelling_of_it(
        self,
    ) -> None:
        port = urlsplit(self.pages.index_url).port
        crafted = (
            f"http://127.0.0.1:{port}\\@other.example/index.html",
            f"http://other.example@127.0.0.1:{port}/index.html",
            f"http://0x7f.1:{port}/index.html",
            f"http://2130706433:{port}/index.html",
            f"http://127.0.0.1:{port}\t/index.html",
        )
        spellings = (
            f"HTTP://LOCALHOST:{port}/index.html",
            f"http://localhost.:{port}/index.html",
            f"http://[::1]:{port}/index.html",
            f"http://127.0.0.1:{port}/index.html#again",
        )
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()

            unresolved = self.session_error(session, "open", self.pages.challenge_url)
            self.assertEqual("challenge_needs_human", unresolved["code"])
            before = self.session_result(session, "get", "url")

            for url in crafted:
                with self.subTest(url=url):
                    error = self.wire_rejection(session, url)
                    self.assertEqual("protocol_violation", error["code"])
                    self.assertIn("URL refused: write", cast("str", error["detail"]))
                    self.assertEqual(2, self.cli(session, "open", url).returncode)
            for url in spellings:
                with self.subTest(url=url):
                    refused = self.session_error(session, "open", url)
                    self.assertEqual("site_cooling_down", refused["code"])
            self.assertEqual(before, self.session_result(session, "get", "url"))

            self.now += timedelta(minutes=10)
            self.session_result(session, "open", f"HTTP://127.0.0.1:{port}/index.html")
            self.assertEqual(
                {"url": self.pages.index_url},
                self.session_result(session, "get", "url"),
            )
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
