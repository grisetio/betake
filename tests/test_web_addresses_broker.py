from __future__ import annotations

import itertools
import json
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final, cast

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverMedia,
    DriverMediaBody,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    DriverTab,
    LoadState,
    MediaKind,
)
from betake.journal import SQLiteJournal
from betake.web_addresses import BACKSLASH, NON_ASCII_HOST, NUMERIC_HOST, USERINFO
from tests.broker_client import (
    error_of,
    open_command_request,
    receive_message,
    run_cli,
)
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    RunningBroker,
)
from tests.test_site_pacing_broker import SiteDriver
from tests.test_web_reader_broker import ReaderBrokerTestCase, error_of_page

NOW: Final = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
CHALLENGED: Final = "https://challenged.example/page"
CRAFTED: Final[dict[str, str]] = {
    "https://other.example\\@challenged.example/": BACKSLASH,
    "https://challenged.example\\@other.example/": BACKSLASH,
    "https://other.example@challenged.example/": USERINFO,
    "https://glaßdoor.com/": NON_ASCII_HOST,
    "http://0x7f.1/": NUMERIC_HOST,
}
SAME_SITE_SPELLINGS: Final = (
    "HTTPS://CHALLENGED.EXAMPLE/page",
    "https://challenged.example./page",
    "https://www.Challenged.Example:443/page",
)
PNG: Final = b"\x89PNG\r\n\x1a\nmedia-sentinel-426"


class RedirectingDriver(SiteDriver):
    def __init__(self) -> None:
        super().__init__()
        self.landing: dict[str, str] = {}

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        tab = await super().navigate(tab_id, url, wait_until=wait_until)
        landed = DriverTab(tab_id, self.landing.get(url, tab.url), tab.title)
        self.tabs[tab_id] = landed
        return landed


class BrokerAddressTestCase(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.now = NOW
        self.driver = RedirectingDriver()

    def broker(self) -> Broker:
        return Broker(
            self.root / "broker.sock",
            driver=self.driver,
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
            supervision=FIRST_RESTART_ONLY,
            wall_clock=lambda: self.now,
        )

    def send(self, operation: str, arguments: dict[str, object]) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session="agent",
            request_id=f"address-{next(self.request_ids)}",
            operation=operation,
            arguments=arguments,
        ) as connection:
            first = receive_message(connection)
            if first["type"] != "accepted":
                return first
            return receive_message(connection)

    def failure(self, operation: str, arguments: dict[str, object]) -> dict[str, str]:
        terminal = self.send(operation, arguments)
        self.assertEqual("failed", terminal["status"], terminal)
        return cast("dict[str, str]", terminal["error"])

    def assert_refused(
        self, operation: str, arguments: dict[str, object], reason: str
    ) -> None:
        rejected = self.send(operation, arguments)
        self.assertEqual("error", rejected["type"], rejected)
        error = error_of(rejected)
        self.assertEqual("protocol_violation", error["code"])
        self.assertIn("invalid_request", cast("str", error["detail"]))
        self.assertIn(reason, cast("str", error["detail"]))

    def challenge(self) -> None:
        self.assertEqual(
            "succeeded", self.send("page.open", {"url": CHALLENGED})["status"]
        )

    def navigated_urls(self) -> list[str]:
        return [call[1] for call in self.driver.navigation_calls]


class OpenAndNewTabAddressTests(BrokerAddressTestCase):
    def test_a_crafted_address_never_reaches_the_browser(self) -> None:
        with RunningBroker(self.broker()):
            for operation in ("page.open", "tab.new"):
                for url, reason in CRAFTED.items():
                    with self.subTest(operation=operation, url=url):
                        self.assert_refused(operation, {"url": url}, reason)

        self.assertEqual([], self.navigated_urls())

    def test_another_spelling_of_a_cooling_site_is_refused(self) -> None:
        with RunningBroker(self.broker()):
            self.challenge()
            refused = {
                (operation, url): self.failure(operation, {"url": url})["code"]
                for operation in ("page.open", "tab.new")
                for url in SAME_SITE_SPELLINGS
            }

        self.assertEqual({"site_cooling_down"}, set(refused.values()))
        self.assertEqual([CHALLENGED], self.navigated_urls())

    def test_the_browser_receives_only_the_canonical_address(self) -> None:
        with RunningBroker(self.broker()):
            self.send("page.open", {"url": "HTTPS://Clean.Example:443"})
            self.send("tab.new", {"url": "https://CLEAN.example?q=1"})

        self.assertEqual(
            ["https://clean.example/", "https://clean.example/?q=1"],
            self.navigated_urls(),
        )


class RestoredTabAddressTests(BrokerAddressTestCase):
    def restart_and_use(self, running: RunningBroker) -> dict[str, object]:
        running.stop_browser()
        running.launch_browser()
        return self.send("page.get_url", {})

    def test_a_tab_whose_last_address_is_unsafe_reopens_blank(self) -> None:
        self.driver.landing["https://clean.example/"] = (
            "https://user@challenged.example/"
        )
        with RunningBroker(self.broker()) as running:
            self.send("page.open", {"url": "https://clean.example/"})
            navigations = len(self.driver.navigation_calls)
            reopened = self.restart_and_use(running)

        self.assertEqual("succeeded", reopened["status"], reopened)
        self.assertEqual({"url": "about:blank"}, reopened["result"])
        self.assertEqual(navigations, len(self.driver.navigation_calls))

    def test_a_tab_reopens_at_the_canonical_form_of_its_last_address(self) -> None:
        self.driver.landing["https://clean.example/"] = (
            "https://Clean.Example:443/landed"
        )
        with RunningBroker(self.broker()) as running:
            self.send("page.open", {"url": "https://clean.example/"})
            self.restart_and_use(running)

        self.assertEqual("https://clean.example/landed", self.navigated_urls()[-1])

    def test_a_restored_spelling_of_a_cooling_site_is_refused(self) -> None:
        self.driver.landing[CHALLENGED] = "https://CHALLENGED.example./page"
        with RunningBroker(self.broker()) as running:
            self.challenge()
            navigations = len(self.driver.navigation_calls)
            refused = self.restart_and_use(running)
            self.now += timedelta(minutes=10)
            reopened = self.send("page.get_url", {})

        self.assertEqual("site_cooling_down", error_of(refused)["code"])
        self.assertEqual("succeeded", reopened["status"])
        self.assertEqual(
            "https://challenged.example./page",
            self.navigated_urls()[navigations],
        )


class MediaAddressTests(BrokerAddressTestCase):
    def setUp(self) -> None:
        super().setUp()
        target = object()
        self.driver.page_snapshot = DriverPageSnapshot(
            url="https://shop.test/gallery",
            document=DriverSnapshotDocument(
                (DriverAccessibilityNode("img", "Harbor", target=target),)
            ),
        )

    def save(self, media_url: str) -> dict[str, object]:
        self.driver.media = DriverMedia(MediaKind.IMAGE, media_url)
        with RunningBroker(self.broker()):
            run_cli(self.root, ("snapshot",), session="agent")
            completed = run_cli(self.root, ("save", "@e1", "--json"), session="agent")
        return json.loads(completed.stdout)

    def requested(self) -> list[object]:
        return [call[2] for call in self.driver.media_calls if call[0] == "requested"]

    def test_media_at_an_unsafe_address_is_not_requested(self) -> None:
        for url in (
            "https://user@cdn.shop.test/harbor.png",
            "https://cdn.shop.test\\@other.test/harbor.png",
            "http://0x7f.1/harbor.png",
        ):
            with self.subTest(url=url):
                self.driver.media_calls.clear()
                error = cast("dict[str, str]", self.save(url)["error"])
                self.assertEqual("not_found", error["code"])
                self.assertIn("not fetched", error["detail"])
                self.assertEqual([], self.requested())

    def test_media_already_received_is_saved_without_a_request(self) -> None:
        url = "https://user@cdn.shop.test/harbor.png"
        self.driver.received_media_by_url[url] = DriverMediaBody(PNG, "image/png")
        saved = self.save(url)

        self.assertIn("result", saved, saved)
        self.assertEqual([], self.requested())

    def test_media_is_requested_at_its_canonical_address(self) -> None:
        canonical = "https://cdn.shop.test/harbor.png"
        self.driver.requested_media_by_url[canonical] = DriverMediaBody(
            PNG, "image/png"
        )
        saved = self.save("https://CDN.shop.test:443/harbor.png")

        self.assertIn("result", saved, saved)
        self.assertEqual([canonical], self.requested())


class FetchAddressTests(ReaderBrokerTestCase):
    def test_a_crafted_address_is_refused_before_any_tab_opens(self) -> None:
        with RunningBroker(self.broker()):
            for url, reason in CRAFTED.items():
                with self.subTest(url=url):
                    with open_command_request(
                        self.root / "broker.sock",
                        session="agent",
                        request_id=f"fetch-{next(self.request_ids)}",
                        operation="web.fetch",
                        arguments={"urls": ["https://clean.test/", url]},
                    ) as connection:
                        rejected = receive_message(connection)
                    self.assertEqual("error", rejected["type"])
                    self.assertIn(reason, cast("str", error_of(rejected)["detail"]))

        self.assertEqual(0, self.driver.create_tab_calls)
        self.assertEqual([], self.driver.navigation_calls)

    def test_another_spelling_of_a_cooling_site_is_refused(self) -> None:
        self.driver.challenged_hosts.add("shield.test")
        with RunningBroker(self.broker()):
            self.fetch("https://shield.test/page")
            opened = self.driver.create_tab_calls
            pages = self.pages_of(
                self.fetch(
                    "HTTPS://SHIELD.TEST/again",
                    "https://shield.test./again",
                    "https://www.shield.test:443/again",
                )
            )

        self.assertEqual(
            ["site_cooling_down"] * 3, [error_of_page(page)["code"] for page in pages]
        )
        self.assertEqual(opened, self.driver.create_tab_calls)

    def test_the_browser_receives_only_the_canonical_address(self) -> None:
        with RunningBroker(self.broker()):
            pages = self.pages_of(self.fetch("HTTPS://Docs.Test:443"))

        self.assertEqual("https://docs.test/", pages[0]["url"])
        self.assertEqual(
            ["https://docs.test/"], [call[1] for call in self.driver.navigation_calls]
        )


class CliAddressTests(unittest.TestCase):
    def test_the_cli_says_how_to_write_a_refused_address(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for command in (("open",), ("tab", "new"), ("fetch",)):
                for url, reason in CRAFTED.items():
                    with self.subTest(command=command, url=url):
                        completed = run_cli(root, (*command, url))
                        self.assertEqual(2, completed.returncode)
                        self.assertEqual(
                            f"betake: error: URL refused: {reason}\n",
                            completed.stderr,
                        )


if __name__ == "__main__":
    unittest.main()
