from __future__ import annotations

import time
import unittest

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.outside_requests import outside_requests

OUTSIDE_HOST = "outside.test"
IDLE_SECONDS = 45.0
IDLE_NAVIGATIONS = 5


@engine_neutral
class LoopbackOnlyTests(InProcessLiveHarness, unittest.TestCase):
    def test_a_page_off_loopback_reaches_only_the_recording_proxy(self) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.index_url)
            outside_requests().take()

            for url in (f"http://{OUTSIDE_HOST}/", f"https://{OUTSIDE_HOST}/"):
                self.cli(session, "open", url, "--json")

            self.assertEqual(
                {("GET", OUTSIDE_HOST), ("CONNECT", f"{OUTSIDE_HOST}:443")},
                {
                    (request.method, request.host)
                    for request in outside_requests().take()
                },
            )
            self.stop_browser()

    def test_background_services_stay_on_loopback_while_pages_load(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.index_url)
            for number in range(IDLE_NAVIGATIONS):
                time.sleep(IDLE_SECONDS / IDLE_NAVIGATIONS)
                self.session_result(session, "open", f"{self.pages.index_url}?{number}")
            self.stop_browser()

        self.assertEqual((), outside_requests().take())


if __name__ == "__main__":
    unittest.main()
