from __future__ import annotations

import unittest

from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral
from tests.live_support import (
    DEFERRED_TITLE,
    MARKUP_TITLE,
)


@engine_neutral
class LiveTitleTests(InProcessLiveHarness, unittest.TestCase):
    def test_every_navigation_returns_the_title_its_document_loaded_with(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()

            created = self.session_result(
                session, "tab", "new", self.pages.title_url("markup")
            )
            self.assertEqual(MARKUP_TITLE, created["title"])
            for name, title in (
                ("untitled", ""),
                ("empty", ""),
                ("deferred", DEFERRED_TITLE),
                ("markup", MARKUP_TITLE),
            ):
                with self.subTest(name):
                    opened = self.session_result(
                        session, "open", self.pages.title_url(name)
                    )
                    self.assertEqual(title, opened["title"])
            self.assertEqual(
                DEFERRED_TITLE, self.session_result(session, "back")["title"]
            )
            self.assertEqual(
                DEFERRED_TITLE, self.session_result(session, "reload")["title"]
            )
            self.assertEqual(
                MARKUP_TITLE, self.session_result(session, "forward")["title"]
            )
            self.stop_browser()
