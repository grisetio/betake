from __future__ import annotations

import time
import unittest
from contextlib import ExitStack
from typing import Final

from benchmark.broker_main import committed_loads, watch_loads
from betake.page_classifier import LOOPBACK_SITE
from betake.protocol.errors import SITE_BLOCKED
from tests.broker_test_support import RunningBroker
from tests.in_process_broker import InProcessLiveHarness
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import (
    snapshot_ref,
)

POLL_SECONDS: Final = 0.05
LOAD_TIMEOUT_SECONDS: Final = 10.0
TASK_SITE: Final = "shop.example"
OPENER_PAGE: Final = "opens.html"
OPENERS: Final = (
    'link "Linked"',
    'button "Tabbed"',
    'button "Windowed"',
)
PAGES: Final = {
    OPENER_PAGE: (
        "<!doctype html><title>Opens</title>"
        '<a href="elsewhere.html" target="_blank">Linked</a>'
        "<button type=\"button\" onclick=\"window.open('elsewhere.html', '_blank')\">"
        "Tabbed</button>"
        "<button type=\"button\" onclick=\"window.open('elsewhere.html', 'signin',"
        " 'popup,width=320,height=240')\">Windowed</button>"
    ),
    "elsewhere.html": "<!doctype html><title>Elsewhere</title><p>elsewhere</p>",
}


@serial_live(reason="opens a windowed pop-up under a 10 s load timeout")
@engine_neutral
class PopUpSiteLockTests(InProcessLiveHarness, unittest.TestCase):
    in_process_driver = True

    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def test_a_pop_up_off_the_task_site_is_counted_and_trips_the_lock(self) -> None:
        for name, source in PAGES.items():
            (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        for index, control in enumerate(OPENERS):
            with self.subTest(control), ExitStack() as stack:
                load_file = self.root / f"loads-{index}.jsonl"
                lock = watch_loads(stack, frozenset({LOOPBACK_SITE}), load_file)
                assert lock is not None
                with RunningBroker(self.in_process_broker(), start_browser=False):
                    self.start_browser()
                    session = self.session_name()
                    opener = str(
                        self.session_result(
                            session, "tab", "new", self.fixture_url(OPENER_PAGE)
                        )["tab_id"]
                    )
                    content = str(
                        self.session_result(session, "snapshot", "-i", "--tab", opener)[
                            "content"
                        ]
                    )
                    lock.sites = frozenset({TASK_SITE})
                    self.session_result(
                        session,
                        "click",
                        f"@{snapshot_ref(content, control)}",
                        "--tab",
                        opener,
                    )
                    deadline = time.monotonic() + LOAD_TIMEOUT_SECONDS
                    while len(committed_loads(load_file)) < 2:
                        if time.monotonic() > deadline:
                            self.fail("the pop-up's load never reached the load file")
                        time.sleep(POLL_SECONDS)

                    self.assertEqual(
                        [LOOPBACK_SITE, LOOPBACK_SITE],
                        [load["site"] for load in committed_loads(load_file)],
                    )
                    self.assertEqual(LOOPBACK_SITE, lock.tripped)
                    self.assertEqual(
                        SITE_BLOCKED, self.session_error(session, "tab", "list")["code"]
                    )
                    self.stop_browser()


if __name__ == "__main__":
    unittest.main()
