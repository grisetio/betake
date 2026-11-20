from __future__ import annotations

import unittest
from typing import Final

from betake.protocol.errors import BROWSER_PAGE
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral

NEW_TAB_PAGE: Final = "about:newtab"
PAGE_COMMANDS: Final = (
    ("scroll", "down", "600"),
    ("snapshot", "-i"),
    ("look",),
)


@engine_neutral
class FirefoxBrowserPageTests(InProcessLiveHarness, unittest.TestCase):
    def test_page_commands_on_the_new_tab_page_say_it_is_a_browser_page(
        self,
    ) -> None:
        with RunningBroker(self.in_process_broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            self.session_result(session, "tab", "new", self.pages.index_url)
            self.session_result(session, "open", self.pages.index_url)

            self.session_result(session, "back")

            self.assertEqual(
                NEW_TAB_PAGE, self.session_result(session, "get", "url")["url"]
            )
            for command in PAGE_COMMANDS:
                with self.subTest(command=command[0]):
                    self.assertEqual(
                        BROWSER_PAGE, self.session_error(session, *command)["code"]
                    )
            self.session_result(session, "forward")
            self.session_result(session, "snapshot", "-i")
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
