from __future__ import annotations

import asyncio
import dataclasses
import time
import unittest
from collections.abc import Callable
from typing import Final, cast

from live_web.browser_processes import PsProcessTable
from live_web.driver import DriverPageOpened
from live_web.firefox_driver import FirefoxDriver
from live_web.protocol import ProtocolError
from tests.broker_test_support import RunningBroker
from tests.camoufox_live_support import CamoufoxLiveHarness
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase, FixtureServer
from tests.live_engines import engine_specific
from tests.macos_windows import on_screen_windows

CLICKED_POP_UP_TESTS: Final = (
    "test_camoufox_tab_list and test_camoufox_acceptance open pop-ups by a click"
)
POP_UPS_ALLOWED: Final = {"dom.disable_open_during_load": False}
EVENT_TIMEOUT_SECONDS: Final = 10.0
POLL_SECONDS: Final = 0.05
REPORT: Final = "fetch('/report', {method: 'POST', body: JSON.stringify(%s)});"
PAGES: Final = {
    "/opens-sign-in": (
        "<!doctype html><title>Opener</title>"
        "<script>window.open('/sign-in', '_blank');</script>"
    ),
    "/sign-in": (
        "<!doctype html><title>Sign in</title><p>signing in</p>"
        "<script>setTimeout(() => { location.href = '/signed-in'; }, 300);</script>"
    ),
    "/signed-in": "<!doctype html><title>Signed in</title><p>signed in</p>",
    "/opens-sized": (
        "<!doctype html><title>Sized opener</title><script>"
        "document.addEventListener('visibilitychange', () => {"
        + REPORT % "{page: 'opener visibility', state: document.visibilityState}"
        + "});"
        + REPORT % "{page: 'opener', width: outerWidth, height: outerHeight}"
        + "window.open('/bars', '_blank', 'popup,width=320,height=240');</script>"
    ),
    "/bars": (
        "<!doctype html><title>Bars</title><script>"
        + REPORT
        % (
            "{page: 'pop-up', width: outerWidth, height: outerHeight,"
            " opener: window.opener !== null, bars: [locationbar, menubar,"
            " personalbar, scrollbars, statusbar, toolbar].map((bar) => bar.visible)}"
        )
        + "</script>"
    ),
    "/follows-link": (
        "<!doctype html><title>Link</title>"
        '<a id="next" href="/link-target" target="_blank">next</a>'
        "<script>document.getElementById('next').click();</script>"
    ),
    "/target": "<!doctype html><title>Target</title><p>target</p>",
    "/link-target": (
        "<!doctype html><title>Link target</title><script>"
        + REPORT % "{page: 'link target', opener: window.opener !== null}"
        + "</script>"
    ),
    "/opens-and-closes": (
        "<!doctype html><title>Closer</title><script>"
        "window.open('/target', '_blank').close();"
        "window.open('/closes-itself', '_blank');</script>"
    ),
    "/closes-itself": (
        "<!doctype html><title>Closing</title><script>window.close();</script>"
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


def browser_tree(root: int) -> frozenset[int]:
    records = PsProcessTable().snapshot()
    tree = {root}
    grew = True
    while grew:
        grew = False
        for record in records:
            if record.parent_pid in tree and record.pid not in tree:
                tree.add(record.pid)
                grew = True
    return frozenset(tree)


@engine_specific(*FIREFOX_ENGINES, covered_by=CLICKED_POP_UP_TESTS)
class FirefoxPopUpDriverTests(FirefoxCase):
    async def asyncSetUp(self) -> None:
        self.server = self.enterContext(FixtureServer(pages=PAGES))
        self.opened: list[DriverPageOpened] = []
        self.navigated: list[tuple[str, str]] = []
        self.closed: list[str] = []
        config = self.config()
        driver = FirefoxDriver(
            dataclasses.replace(
                config, extra_prefs={**config.extra_prefs, **POP_UPS_ALLOWED}
            )
        )

        async def record_opened(event: DriverPageOpened) -> None:
            self.opened.append(event)

        driver.set_page_opened_handler(record_opened)
        driver.set_navigation_handler(
            lambda tab_id, url: self.navigated.append((tab_id, url))
        )
        driver.set_page_closed_handler(self.closed.append)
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

    async def test_a_window_open_pop_up_is_reported_once_with_its_opener(
        self,
    ) -> None:
        opener = await self.open("/opens-sign-in")
        await self.eventually(lambda: bool(self.opened), "no pop-up was reported")
        popup = self.opened[0].tab.tab_id
        await self.eventually(
            lambda: (popup, self.url("/signed-in")) in self.navigated,
            "the pop-up's own navigation was not reported",
        )

        self.assertEqual([opener], [event.opener_tab_id for event in self.opened])
        self.assertNotEqual(opener, popup)
        self.assertEqual(self.url("/signed-in"), await self.driver.get_url(popup))
        self.assertEqual("Signed in", await self.driver.get_title(popup))
        self.assertEqual(self.url("/opens-sign-in"), await self.driver.get_url(opener))
        await self.driver.create_tab(self.url("/target"))
        await asyncio.sleep(0.5)
        self.assertEqual(1, len(self.opened))

        await self.driver.close_tab(popup)
        self.assertEqual([], self.closed)
        with self.assertRaises(ProtocolError):
            await self.driver.get_url(popup)

    async def test_a_sized_pop_up_opens_as_a_tab_and_puts_nothing_on_screen(
        self,
    ) -> None:
        await self.open("/opens-sized")
        await self.eventually(
            lambda: bool(self.reports("pop-up")), "the pop-up never reported"
        )
        opener_view = self.reports("opener")[0]
        popup_view = self.reports("pop-up")[0]

        self.assertEqual(
            (opener_view["width"], opener_view["height"]),
            (popup_view["width"], popup_view["height"]),
        )
        self.assertTrue(popup_view["opener"])
        self.assertEqual([False] * 6, popup_view["bars"])
        await self.eventually(
            lambda: bool(self.reports("opener visibility")),
            "the opener never changed visibility",
        )
        self.assertEqual(
            ["hidden"], [r["state"] for r in self.reports("opener visibility")]
        )
        self.assertEqual(1, len(self.opened))
        pid = self.driver.browser_pid
        assert pid is not None
        tree = browser_tree(pid)
        self.assertEqual(
            [], [window for window in on_screen_windows() if window.pid in tree]
        )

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

    async def test_pop_ups_that_close_at_once_are_reported_closed_and_forgotten(
        self,
    ) -> None:
        opener = await self.open("/opens-and-closes")
        await self.eventually(
            lambda: len(self.closed) == 2, "the pop-ups were not reported closed"
        )

        self.assertEqual(
            [opener, opener], [event.opener_tab_id for event in self.opened]
        )
        self.assertCountEqual([event.tab.tab_id for event in self.opened], self.closed)
        for tab_id in self.closed:
            with self.assertRaises(ProtocolError) as caught:
                await self.driver.get_url(tab_id)
            self.assertEqual("not_found", caught.exception.code)
        self.assertEqual(
            self.url("/opens-and-closes"), await self.driver.get_url(opener)
        )


@engine_specific(*FIREFOX_ENGINES, covered_by=CLICKED_POP_UP_TESTS)
class FirefoxPopUpSessionTests(CamoufoxLiveHarness, unittest.TestCase):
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
        with RunningBroker(self.broker(), start_browser=False):
            self.start_browser()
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
            self.stop_browser()


if __name__ == "__main__":
    unittest.main()
