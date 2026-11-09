from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Final

from live_web.driver import DriverPageOpened, DriverTab
from live_web.firefox_driver import (
    EXTERNAL_APP_REQUESTED_EVENT,
    FILE_CHOOSER_OPENED_EVENT,
    PRINT_REQUESTED_EVENT,
    TAB_CLOSED_EVENT,
    TAB_NAVIGATED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
)

POPUP_URL: Final = "http://127.0.0.1/sign-in"
SIGNED_IN_URL: Final = "http://127.0.0.1/signed-in"


class RecordingDriver(FirefoxDriver):
    def __init__(self, root: Path) -> None:
        super().__init__(
            FirefoxDriverConfig(
                profile_dir=root / "profile",
                browser_dir=root / "browser",
                build=FirefoxBuild.SIGNED,
                release=FirefoxRelease("153.6.0", "20261022211647"),
                profile_authority_path=root / "authority.json",
            )
        )
        self.calls: list[tuple[str, Mapping[str, object]]] = []

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        self.calls.append((method, params or {}))
        return {}


class OpenedTabTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.driver = RecordingDriver(Path(directory.name))
        self.driver._tabs["tab-1"] = "1"
        self.driver._handles["1"] = "tab-1"
        self.opened: list[DriverPageOpened] = []
        self.navigated: list[tuple[str, str]] = []
        self.closed: list[str] = []
        self.driver.set_navigation_handler(
            lambda tab_id, url: self.navigated.append((tab_id, url))
        )
        self.driver.set_page_closed_handler(self.closed.append)

    def open(self, handle: str, opener: object = "1") -> None:
        self.driver._on_event(
            {
                "name": TAB_OPENED_EVENT,
                "tab": handle,
                "opener": opener,
                "url": "about:blank",
                "title": "",
            }
        )

    async def settled(self) -> None:
        while self.driver._report_tasks:
            await asyncio.sleep(0)

    async def test_a_page_opened_tab_is_registered_and_reported_once(self) -> None:
        async def record(event: DriverPageOpened) -> None:
            self.opened.append(event)

        self.driver.set_page_opened_handler(record)
        self.open("2")
        self.open("2")
        await self.settled()

        self.assertEqual(["tab-1"], [event.opener_tab_id for event in self.opened])
        tab_id = self.opened[0].tab.tab_id
        self.assertNotEqual("tab-1", tab_id)
        self.assertEqual(DriverTab(tab_id, "about:blank", ""), self.opened[0].tab)
        self.assertEqual("2", self.driver._handle(tab_id))

    async def test_an_unknown_opener_reports_no_opener(self) -> None:
        async def record(event: DriverPageOpened) -> None:
            self.opened.append(event)

        self.driver.set_page_opened_handler(record)
        self.open("2", opener="9")
        self.open("3", opener=None)
        await self.settled()

        self.assertEqual([None, None], [event.opener_tab_id for event in self.opened])

    async def test_a_navigation_during_the_report_is_repeated_once_it_is_recorded(
        self,
    ) -> None:
        release = asyncio.Event()
        recorded: list[tuple[str, str]] = []

        async def record(event: DriverPageOpened) -> None:
            await release.wait()
            recorded.extend(self.navigated)
            self.opened.append(event)

        self.driver.set_page_opened_handler(record)
        self.open("2")
        await asyncio.sleep(0)
        for url in (POPUP_URL, SIGNED_IN_URL):
            self.driver._on_event({"name": TAB_NAVIGATED_EVENT, "tab": "2", "url": url})
        release.set()
        await self.settled()

        tab_id = self.opened[0].tab.tab_id
        self.assertEqual([(tab_id, POPUP_URL), (tab_id, SIGNED_IN_URL)], recorded)
        self.assertEqual(
            [
                (tab_id, POPUP_URL),
                (tab_id, SIGNED_IN_URL),
                (tab_id, SIGNED_IN_URL),
            ],
            self.navigated,
        )

    async def test_every_navigation_reports_the_document_changed(self) -> None:
        changed: list[str] = []
        self.driver.set_document_changed_handler(changed.append)

        for url in (SIGNED_IN_URL, SIGNED_IN_URL):
            self.driver._on_event({"name": TAB_NAVIGATED_EVENT, "tab": "1", "url": url})

        self.assertEqual(["tab-1", "tab-1"], changed)

    async def test_a_pop_up_closed_before_its_report_is_reported_closed_first(
        self,
    ) -> None:
        async def record(event: DriverPageOpened) -> None:
            self.opened.append(event)

        self.driver.set_page_opened_handler(record)
        self.open("2")
        self.driver._on_event({"name": TAB_CLOSED_EVENT, "tab": "2"})
        await self.settled()

        tab_id = self.opened[0].tab.tab_id
        self.assertEqual([tab_id], self.closed)
        self.assertNotIn(tab_id, self.driver._tabs)
        self.assertEqual([], self.driver.calls)

    async def test_a_failed_report_closes_the_pop_up(self) -> None:
        async def refuse(event: DriverPageOpened) -> None:
            raise RuntimeError("refused")

        self.driver.set_page_opened_handler(refuse)
        self.open("2")
        await self.settled()

        self.assertEqual([("close_tab", {"tab": "2"})], self.driver.calls)
        self.assertEqual({"tab-1": "1"}, self.driver._tabs)
        self.assertEqual([], self.closed)

    async def test_stopping_cancels_a_pending_report(self) -> None:
        cancelled = asyncio.Event()

        async def hang(event: DriverPageOpened) -> None:
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                cancelled.set()
                raise

        self.driver.set_page_opened_handler(hang)
        self.open("2")
        await asyncio.sleep(0)
        await self.driver.stop()

        self.assertTrue(cancelled.is_set())
        self.assertEqual(set(), self.driver._report_tasks)
        self.assertEqual({}, self.driver._tabs)


class OutsideRequestTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.driver = RecordingDriver(Path(directory.name))
        self.driver._tabs["tab-1"] = "1"
        self.driver._handles["1"] = "tab-1"

    def test_each_refused_scheme_is_reported_once_for_its_tab(self) -> None:
        for scheme in ("mailto", "mailto", "Mailto", "tel", 7):
            self.driver._on_event(
                {"name": EXTERNAL_APP_REQUESTED_EVENT, "tab": "1", "scheme": scheme}
            )

        self.assertEqual(
            ("mailto", "tel"), self.driver.take_external_app_requests("tab-1")
        )
        self.assertEqual((), self.driver.take_external_app_requests("tab-1"))

    def test_a_print_request_is_reported_once(self) -> None:
        self.driver._on_event({"name": PRINT_REQUESTED_EVENT, "tab": "1"})

        self.assertTrue(self.driver.take_print_request("tab-1"))
        self.assertFalse(self.driver.take_print_request("tab-1"))

    def test_a_closed_tab_forgets_its_requests(self) -> None:
        self.driver._on_event(
            {"name": EXTERNAL_APP_REQUESTED_EVENT, "tab": "1", "scheme": "mailto"}
        )
        self.driver._on_event({"name": PRINT_REQUESTED_EVENT, "tab": "1"})
        self.driver._on_event({"name": TAB_CLOSED_EVENT, "tab": "1"})

        self.assertEqual((), self.driver.take_external_app_requests("tab-1"))
        self.assertFalse(self.driver.take_print_request("tab-1"))


if __name__ == "__main__":
    unittest.main()


class FileChooserTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.driver = RecordingDriver(Path(directory.name))
        self.driver._tabs["tab-1"] = "1"
        self.driver._handles["1"] = "tab-1"

    def test_an_opened_chooser_is_reported_once_for_its_tab(self) -> None:
        self.driver._on_event({"name": FILE_CHOOSER_OPENED_EVENT, "tab": "1"})
        self.driver._on_event({"name": FILE_CHOOSER_OPENED_EVENT, "tab": "9"})

        self.assertTrue(self.driver.take_unanswered_file_chooser("tab-1"))
        self.assertFalse(self.driver.take_unanswered_file_chooser("tab-1"))

    def test_a_closed_tab_forgets_its_chooser(self) -> None:
        self.driver._on_event({"name": FILE_CHOOSER_OPENED_EVENT, "tab": "1"})
        self.driver._on_event({"name": TAB_CLOSED_EVENT, "tab": "1"})

        self.assertFalse(self.driver.take_unanswered_file_chooser("tab-1"))
