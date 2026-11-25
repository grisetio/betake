from __future__ import annotations

import json
import time
import unittest
from typing import Final, cast

from tests.broker_test_support import RunningBroker
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import LiveHarness, snapshot_ref

POLL_SECONDS: Final = 0.05
POP_UP_TIMEOUT_SECONDS: Final = 10.0
OPENER_PAGE: Final = "opens.html"
OPENED: Final = {
    'link "Linked"': "linked.html",
    'button "Tabbed"': "tabbed.html",
    'button "Windowed"': "windowed.html",
}
PAGES: Final = {
    OPENER_PAGE: (
        "<!doctype html><title>Opens</title>"
        '<a href="linked.html" target="_blank">Linked</a>'
        "<button type=\"button\" onclick=\"window.open('tabbed.html', '_blank')\">"
        "Tabbed</button>"
        "<button type=\"button\" onclick=\"window.open('windowed.html', 'signin',"
        " 'popup,width=320,height=240')\">Windowed</button>"
    ),
    **{
        page: f"<!doctype html><title>{page}</title><p>{page}</p>"
        for page in OPENED.values()
    },
}


@serial_live(
    reason="asserts page-load classification completes within the 250 ms budget"
)
@engine_neutral
class PopUpPageLoadTests(LiveHarness, unittest.TestCase):
    journaled = True

    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def tab_urls(self, session: str) -> list[str]:
        tabs = cast(
            "list[dict[str, object]]",
            self.session_result(session, "tab", "list")["tabs"],
        )
        return [str(tab["url"]) for tab in tabs]

    def wait_for_tab(self, session: str, url: str) -> None:
        deadline = time.monotonic() + POP_UP_TIMEOUT_SECONDS
        while url not in self.tab_urls(session):
            if time.monotonic() > deadline:
                self.fail(f"{url} never entered the session's tab list")
            time.sleep(POLL_SECONDS)

    def page_loads(self, session: str) -> list[tuple[object, object]]:
        completed = self.cli(session, "logs", "--full", "--json")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return [
            (record["page_class"], record["http_status"])
            for record in json.loads(completed.stdout)["result"]["records"]
            if record["event_type"] == "page.load"
        ]

    def test_each_pop_up_records_its_first_page_load(self) -> None:
        for name, source in PAGES.items():
            (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
            session = self.session_name()
            opener = str(
                self.session_result(
                    session, "tab", "new", self.fixture_url(OPENER_PAGE)
                )["tab_id"]
            )
            for count, (control, page) in enumerate(OPENED.items(), start=2):
                with self.subTest(control):
                    content = str(
                        self.session_result(session, "snapshot", "-i", "--tab", opener)[
                            "content"
                        ]
                    )
                    self.session_result(
                        session,
                        "click",
                        f"@{snapshot_ref(content, control)}",
                        "--tab",
                        opener,
                    )
                    self.wait_for_tab(session, self.fixture_url(page))
                    self.assertEqual([("ok", 200)] * count, self.page_loads(session))
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
