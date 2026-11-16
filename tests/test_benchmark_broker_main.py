from __future__ import annotations

import asyncio
import contextlib
import json
import stat
import tempfile
import unittest
from collections.abc import AsyncIterator
from contextlib import ExitStack, asynccontextmanager
from pathlib import Path
from typing import cast
from unittest import mock

from benchmark.broker_main import (
    BLANK_PAGE,
    NO_SITE,
    LoadFile,
    SiteLock,
    broker_command,
    committed_loads,
    every,
    notify_by_file,
    on_commits,
    pin_machine,
)
from betake import installation
from betake.broker import Broker
from betake.firefox_driver import (
    TAB_NAVIGATED_EVENT,
    TAB_OPENED_EVENT,
    FirefoxDriver,
)
from betake.firefox_signals import FirefoxPageLoads
from betake.handoff import Handoff, HandoffServer
from betake.journal import JournalEvent, PageLoadEvent
from betake.machine_identity import DATA_DIR_ENV, encoded_identity, identity_path
from betake.machine_measure import measure_machine
from betake.page_classifier import LOOPBACK_SITE
from betake.protocol import ProtocolError
from tests.broker_test_support import FakeDriver
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

SITE = "shop.example"
PAGE = "https://www.shop.example/item"
GLASSDOOR = "glassdoor.com"
UNSAFE_URLS = (
    "https://evil.example\\@glassdoor.com/",
    "https://evil.example\\.glassdoor.com/",
    "https://glassdoor.com\\reviews",
    "https://glaßdoor.com/",
    "https://glassdöor.com/",
    "https://glassdoor.com/a b",
    " https://glassdoor.com/",
    "https://glassdoor.com/\t",
    "https://glassdoor.com/\x00",
    "https://glass\x7fdoor.com/",
    "https://evil.example@glassdoor.com/",
    "https://user:pass@glassdoor.com/",
    "https://@glassdoor.com/",
    "https://glassdoor%2ecom/",
    "https://evil.example%40glassdoor.com/",
    "http://glassdoor.com/",
    "ftp://glassdoor.com/",
    "javascript:location='https://glassdoor.com/'",
    "data:text/html,glassdoor.com",
    "file:///etc/hosts",
    "about:blank",
    "/Reviews/index.htm",
    "//glassdoor.com/",
    "glassdoor.com/",
    "https://glassdoor.com./",
    "https://GlassDoor.com/",
    "HTTPS://glassdoor.com/",
    "https://glassdoor.com:443/",
    "https://glassdoor.com:8443/",
    "https://1.2.3.4/",
    "https://[::1]/",
    "https://0x7f.1/",
    "https://glassdoor.123/",
    "https://2130706433/",
    "https://glassdoor.com/?",
    "https://glassdoor.com/#",
    "https://xn--gladoor-2va.com/",
)
SAFE_URLS = (
    "https://www.glassdoor.com/Reviews/index.htm?sort=new#top",
    "https://glassdoor.com",
    "https://glassdoor.com/",
)


@asynccontextmanager
async def _opened(_broker: Broker, _url: str | None) -> AsyncIterator[None]:
    yield


def _load(site: str) -> JournalEvent:
    event = object.__new__(PageLoadEvent)
    object.__setattr__(event, "site", site)
    return cast("JournalEvent", event)


class SiteLockTests(unittest.TestCase):
    def test_refuses_navigation_off_site_before_it_starts(self) -> None:
        lock = SiteLock(frozenset({SITE}))
        navigation = lock.navigation(_opened)
        broker = cast("Broker", object())

        async def go(url: str | None) -> None:
            async with navigation(broker, url):
                pass

        asyncio.run(go(PAGE))
        asyncio.run(go(None))
        asyncio.run(go("about:blank"))
        with self.assertRaises(ProtocolError):
            asyncio.run(go("https://ads.example/"))

    def test_an_off_site_load_trips_the_lock_for_every_later_command(self) -> None:
        lock = SiteLock(frozenset({SITE}))
        recorded: list[str] = []

        def remember(_broker: Broker, event: JournalEvent) -> None:
            assert isinstance(event, PageLoadEvent)
            recorded.append(str(event.site))

        record = lock.page_loads(remember)
        execute = lock.execute(lambda *_arguments, **_options: asyncio.sleep(0, "ran"))
        broker = cast("Broker", object())

        record(broker, _load(SITE))
        self.assertEqual("ran", asyncio.run(execute(broker)))  # pyright: ignore[reportArgumentType]
        record(broker, _load("ads.example"))

        self.assertEqual("ads.example", lock.tripped)
        self.assertEqual([SITE, "ads.example"], recorded)
        with self.assertRaises(ProtocolError):
            asyncio.run(execute(broker))  # pyright: ignore[reportArgumentType]

    def test_the_lock_refuses_every_unsafe_url(self) -> None:
        lock = SiteLock(frozenset({GLASSDOOR}))
        self.assertTrue(lock.allows(BLANK_PAGE))
        for url in UNSAFE_URLS:
            if url == BLANK_PAGE:
                continue
            with self.subTest(url=url):
                self.assertFalse(lock.allows(url))
        for url in SAFE_URLS:
            with self.subTest(url=url):
                self.assertTrue(lock.allows(url))

    def test_every_committed_load_trips_the_lock_and_reaches_the_load_file(
        self,
    ) -> None:
        lock = SiteLock(frozenset({SITE}))
        seen: list[str] = []

        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "loads.jsonl"
            with contextlib.ExitStack() as stack:
                on_commits(
                    stack,
                    every([seen.append, LoadFile(path), lock.committed]),
                    lock.committed,
                )
                firefox = FirefoxPageLoads()
                firefox.loaded("t1", {"url": PAGE, "status": 200})
                self.assertIsNone(lock.tripped)
                firefox.loaded("t2", {"url": "https://ads.example/x", "status": 200})
                firefox.loaded("t2", {"url": "https://ads.example/y"})
            committed = committed_loads(path)
            self.assertEqual([PAGE, "https://ads.example/x"], seen)
            self.assertEqual(
                [SITE, "ads.example"], [load["site"] for load in committed]
            )
            self.assertEqual(1, len(firefox.take("t1")))
            self.assertEqual(1, len(firefox.take("t2")))
        self.assertEqual("ads.example", lock.tripped)
        self.assertNotIn("https", path.name)

    def test_every_top_level_navigation_trips_the_lock_without_a_load(
        self,
    ) -> None:
        events: list[object] = []
        for url, tripped in (
            (BLANK_PAGE, None),
            ("", None),
            (PAGE, None),
            ("https://www.shop.example/same#part", None),
            ("https://ads.example/", "ads.example"),
            ("data:text/html,x", NO_SITE),
            ("about:neterror?e=x", NO_SITE),
        ):
            for name in (TAB_NAVIGATED_EVENT, TAB_OPENED_EVENT):
                with (
                    self.subTest(url=url, event=name),
                    contextlib.ExitStack() as stack,
                ):
                    stack.enter_context(
                        mock.patch.object(
                            FirefoxDriver,
                            "_on_event",
                            lambda _driver, message: events.append(message),
                        )
                    )
                    lock, loads = SiteLock(frozenset({SITE})), list[str]()
                    on_commits(stack, loads.append, lock.committed)
                    message = {"name": name, "tab": "h", "url": url}
                    FirefoxDriver._on_event(cast("FirefoxDriver", object()), message)
                    self.assertIs(message, events[-1])
                    self.assertEqual(tripped, lock.tripped)
                    self.assertEqual([], loads)

    def test_loopback_trials_lock_to_loopback(self) -> None:
        lock = SiteLock(frozenset({LOOPBACK_SITE}))
        self.assertTrue(lock.allows("http://127.0.0.1:4000/page"))
        self.assertTrue(lock.allows("http://localhost:4000/"))
        self.assertFalse(lock.allows("https://example.com/"))


class HandoffNoticeTests(unittest.TestCase):
    def test_records_each_admitted_handoff_in_a_private_file(self) -> None:
        admit = HandoffServer.admit
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            path = Path(directory) / "notice" / "handoff.json"
            viewer = Path(directory) / "viewer" / "handoff-url.json"
            path.parent.mkdir()
            viewer.parent.mkdir()
            notify_by_file(stack, path, viewer)
            server = HandoffServer(FakeDriver())

            async def admitted() -> str:
                try:
                    return await server.admit(Handoff("tab-1", "example.test", "r"))
                finally:
                    await server.close()

            url = asyncio.run(admitted())

            self.assertEqual(
                {"count": 1, "site": "example.test"}, json.loads(path.read_text())
            )
            self.assertEqual({"url": url}, json.loads(viewer.read_text()))
            self.assertEqual(0o600, stat.S_IMODE(path.stat().st_mode))
        self.assertIs(admit, HandoffServer.admit)

    def test_the_command_carries_only_the_requested_files(self) -> None:
        self.assertEqual(["-m", "benchmark.broker_main"], broker_command()[1:])
        self.assertEqual(
            ["--handoff-file", "/h", "--handoff-viewer-file", "/v"],
            broker_command(Path("/h"), Path("/v"))[3:],
        )


class PinnedMachineTests(unittest.TestCase):
    def test_the_broker_keeps_presenting_the_imported_identity(self) -> None:
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            data_dir = Path(directory)
            environ = {DATA_DIR_ENV: directory}
            pin_machine(stack, environ)
            self.assertIs(measure_machine, installation.measure_machine)
            stored = identity_path(data_dir)
            stored.parent.mkdir(mode=0o700)
            stored.write_bytes(encoded_identity(SYNTHETIC_IDENTITY))
            stored.chmod(0o600)
            pin_machine(stack, environ)

            self.assertEqual(
                SYNTHETIC_IDENTITY,
                installation.measure_machine().identity(SYNTHETIC_IDENTITY.graphics),
            )


if __name__ == "__main__":
    unittest.main()
