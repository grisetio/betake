from __future__ import annotations

import asyncio
import time
import unittest
from collections.abc import Callable
from typing import Any, Final, cast

from tests import test_live_popup_windows as popup_windows
from tests.firefox_live_support import FirefoxCase, FixtureServer
from tests.live_engines import engine_neutral, serial_live
from tests.live_support import LiveHarness

POP_UPS_ALLOWED: Final = {"dom.disable_open_during_load": False}
EVENT_TIMEOUT_SECONDS: Final = 10.0
POLL_SECONDS: Final = 0.05
REPORT: Final = "fetch('/report', {method: 'POST', body: JSON.stringify(%s)});"
PAGES: Final = {
    "/follows-link": (
        "<!doctype html><title>Link</title>"
        '<a id="next" href="/link-target" target="_blank">next</a>'
        "<script>document.getElementById('next').click();</script>"
    ),
    "/link-target": (
        "<!doctype html><title>Link target</title><script>"
        + REPORT % "{page: 'link target', opener: window.opener !== null}"
        + "</script>"
    ),
}
SESSION_PAGES: Final = {
    "opens-sign-in.html": (
        "<!doctype html><title>Opener</title>"
        "<script>window.open('sign-in.html', '_blank');</script>"
    ),
    "sign-in.html": (
        "<!doctype html><title>Sign in</title><p>signing in</p><script>"
        "setTimeout(() => { location.href = 'signed-in.html'; }, 300);</script>"
    ),
    "signed-in.html": "<!doctype html><title>Signed in</title><p>signed in</p>",
    "target.html": "<!doctype html><title>Target</title><p>target</p>",
}


@serial_live("inspects host on-screen windows")
@engine_neutral
class FirefoxPopUpDriverTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(FixtureServer(pages=PAGES))
        self.opened: list[Any] = []
        driver = self.adapter(self.config(firefox_prefs=POP_UPS_ALLOWED))
        driver.set_page_opened_handler(self.opened.append)
        self.driver = await self.started(driver)

    def url(self, path: str) -> str:
        return self.server.url + path.removeprefix("/")

    async def eventually(self, condition: Callable[[], bool], what: str) -> None:
        deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
        while not condition():
            if time.monotonic() > deadline:
                self.fail(what)
            await asyncio.sleep(POLL_SECONDS)

    async def open(self, path: str) -> str:
        return (await self.driver.create_tab(self.url(path))).tab_id

    def reports(self, page: str) -> list[dict[str, object]]:
        return [
            cast("dict[str, object]", report)
            for report in self.server.reports
            if isinstance(report, dict) and report.get("page") == page
        ]

    async def test_a_link_pop_up_without_an_opener_keeps_its_opener_tab(
        self,
    ) -> None:
        opener = await self.open("/follows-link")
        await self.eventually(lambda: bool(self.opened), "no pop-up was reported")
        popup = self.opened[0].tab.tab_id
        await self.eventually(
            lambda: bool(self.reports("link target")), "the pop-up never loaded"
        )

        self.assertEqual(opener, self.opened[0].opener_tab_id)
        self.assertEqual([False], [r["opener"] for r in self.reports("link target")])
        self.assertEqual(self.url("/link-target"), await self.driver.get_url(popup))


@serial_live("inspects host on-screen windows")
@engine_neutral
class FirefoxPopUpSessionTests(LiveHarness, unittest.TestCase):
    firefox_prefs = POP_UPS_ALLOWED

    def fixture_url(self, name: str) -> str:
        return self.pages.index_url.rsplit("/", 1)[0] + "/" + name

    def tabs(self, session: str) -> list[dict[str, object]]:
        return cast(
            "list[dict[str, object]]",
            self.session_result(session, "tab", "list")["tabs"],
        )

    def test_a_pop_up_belongs_only_to_the_session_whose_tab_opened_it(self) -> None:
        for name, source in SESSION_PAGES.items():
            (self.root / "fixture-pages" / name).write_text(source, encoding="utf-8")
        with self.broker():
            owner = self.session_name("owner")
            other = self.session_name("other")
            other_tab = self.session_result(
                other, "tab", "new", self.fixture_url("target.html")
            )
            opener = self.session_result(
                owner, "tab", "new", self.fixture_url("opens-sign-in.html")
            )

            deadline = time.monotonic() + EVENT_TIMEOUT_SECONDS
            popup: dict[str, object] | None = None
            while time.monotonic() < deadline:
                popup = next(
                    (
                        tab
                        for tab in self.tabs(owner)
                        if tab["url"] == self.fixture_url("signed-in.html")
                    ),
                    None,
                )
                if popup is not None:
                    break
                time.sleep(POLL_SECONDS)
            assert popup is not None, "the pop-up never reached its own page"
            popup_tab = str(popup["tab_id"])

            self.assertEqual("Signed in", popup["title"])
            self.assertEqual(
                {str(opener["tab_id"]), popup_tab},
                {str(tab["tab_id"]) for tab in self.tabs(owner)},
            )
            self.assertEqual(
                [str(other_tab["tab_id"])],
                [str(tab["tab_id"]) for tab in self.tabs(other)],
            )
            self.assertEqual(
                "not_found",
                self.session_error(other, "get", "url", "--tab", popup_tab)["code"],
            )
            self.assertEqual(
                {"url": self.fixture_url("signed-in.html")},
                self.session_result(owner, "get", "url", "--tab", popup_tab),
            )
            self.stop_broker()


@serial_live("inspects host on-screen windows")
@engine_neutral
class FirefoxSizedPopUpTests(
    popup_windows.SizedPopUpWorkflow, LiveHarness, unittest.TestCase
):
    firefox_prefs = POP_UPS_ALLOWED

    def open_sized_pop_up(self, session: str) -> str:
        url = self.fixture_url(popup_windows.OPENER_PAGE) + "#now"
        return str(self.session_result(session, "tab", "new", url)["tab_id"])


if __name__ == "__main__":
    unittest.main()
