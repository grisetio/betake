from __future__ import annotations

import unittest
from typing import Final

from live_web.protocol.errors import BROWSER_PAGE
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.firefox_live_support import FIREFOX_ENGINES
from tests.live_engines import engine_specific

CAMOUFOX_REPLACEMENT: Final = "#289"
NEW_TAB_PAGE: Final = "about:newtab"
PAGE_COMMANDS: Final = (
    ("scroll", "down", "600"),
    ("snapshot", "-i"),
    ("look",),
)


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_REPLACEMENT)
class FirefoxBrowserPageTests(CamoufoxLiveHarness, unittest.TestCase):
    def test_page_commands_on_the_new_tab_page_say_it_is_a_browser_page(
        self,
    ) -> None:
        with RunningBroker(self.broker(), start_browser=False):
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
