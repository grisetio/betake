from __future__ import annotations

import asyncio
import json
import shutil
import tempfile
import time
import unittest
from collections.abc import Iterator
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageLoad,
    DriverPageOpened,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTab,
    DriverTextChunk,
    LoadState,
)
from betake.journal import (
    CaptureEvent,
    CapturePhase,
    EventOutcome,
    JournalQuery,
    PageLoadEvent,
    QueryScope,
    RequestEvent,
    RequestPhase,
    SQLiteJournal,
    project_record,
)
from betake.page_classifier import AbckState, PageSignals
from betake.private_browsing import PrivateBrowsing
from betake.protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_UNAVAILABLE,
    ProtocolError,
)
from betake.session import session_identity
from betake.supervision import SupervisionPolicy
from betake.tab_state import TabLoad, TabState
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    bytes_under,
    run_cli,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_capture_broker import stored_events

IDLE: float = 0.05
FIRST_PRIVATE_TAB: int = 101
SECRET_URL = "https://www.secret-host.example/private/path?token=abc"
SECRET_TITLE = "Just a moment..."
SECRET_BODY = "private body words"
SECRET_HEADING = "private heading words"
VOLATILE_RECORD_KEYS = frozenset(
    {"sequence", "timestamp", "broker_instance_id", "trace_id"}
)


async def secret_signals(load: DriverPageLoad) -> PageSignals:
    return PageSignals(
        load.url, SECRET_TITLE, load.status, (), (), AbckState.ABSENT, SECRET_BODY, 18
    )


class LoadingDriver(FakeDriver):
    title_fails = False

    async def get_title(self, tab_id: str) -> str:
        if self.title_fails:
            raise RuntimeError("the page title could not be read")
        return await super().get_title(tab_id)

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        tab = await super().navigate(tab_id, url, wait_until=wait_until)
        self.queue_page_load(tab_id, url, 403)
        return tab


class FakePrivateDriver(LoadingDriver):
    def __init__(self) -> None:
        super().__init__()
        self.next_tab = FIRST_PRIVATE_TAB
        self.running = False

    async def start(self) -> None:
        await super().start()
        self.running = True

    async def stop(self) -> None:
        self.running = False
        await super().stop()

    def lose(self) -> None:
        self.running = False
        self.crash()

    async def get_title(self, tab_id: str) -> str:
        if not self.healthy:
            raise ProtocolError(BROWSER_CRASHED, "the private browser is not running")
        return await super().get_title(tab_id)


async def no_article(_tab_id: str, _script: str, _argument: object | None) -> object:
    return None


class Routing:
    def __init__(
        self,
        *,
        idle: float = IDLE,
        supervision: SupervisionPolicy | None = None,
    ) -> None:
        self.main = FakeDriver()
        self.private = FakePrivateDriver()
        self.router = PrivateBrowsing(
            self.main,
            self.private,
            idle_stop_seconds=idle,
            supervision=supervision,
        )
        self.closed: list[str] = []
        self.opened: list[DriverPageOpened] = []
        self.router.set_page_closed_handler(self.closed.append)

        async def opened(event: DriverPageOpened) -> None:
            self.opened.append(event)

        self.router.set_page_opened_handler(opened)


async def until(condition: object, timeout: float = 2.0) -> None:
    assert callable(condition)
    loop = asyncio.get_running_loop()
    deadline = loop.time() + timeout
    while not condition():
        if loop.time() > deadline:
            raise AssertionError("condition did not hold in time")
        await asyncio.sleep(0.005)


class PrivateBrowsingRouterTests(unittest.IsolatedAsyncioTestCase):
    async def test_the_private_browser_starts_only_for_a_private_tab(self) -> None:
        routing = Routing()
        await routing.router.start()
        main_tab = await routing.router.create_tab()

        self.assertEqual([], routing.private.start_calls)
        self.assertEqual([None], routing.main.create_tab_jars)

        private_tab = await routing.router.create_tab(jar="session-1")

        self.assertEqual([None], routing.private.start_calls)
        self.assertEqual(["session-1"], routing.private.create_tab_jars)
        self.assertEqual([None], routing.main.create_tab_jars)
        self.assertTrue(routing.router.is_private(private_tab.tab_id))
        self.assertFalse(routing.router.is_private(main_tab.tab_id))

        await routing.router.navigate(
            private_tab.tab_id,
            "https://a.test/",
            wait_until=LoadState.DOM_CONTENT_LOADED,
        )
        await routing.router.navigate(
            main_tab.tab_id, "https://b.test/", wait_until=LoadState.DOM_CONTENT_LOADED
        )
        self.assertEqual(
            [(private_tab.tab_id, "https://a.test/", LoadState.DOM_CONTENT_LOADED)],
            routing.private.navigation_calls,
        )
        self.assertEqual(
            [(main_tab.tab_id, "https://b.test/", LoadState.DOM_CONTENT_LOADED)],
            routing.main.navigation_calls,
        )
        self.assertEqual([None], routing.main.start_calls)
        await routing.router.stop()

    async def test_the_private_browser_stops_once_idle_and_main_is_untouched(
        self,
    ) -> None:
        routing = Routing()
        await routing.router.start()
        first = await routing.router.create_tab(jar="session-1")
        await routing.router.close_tab(first.tab_id)
        second = await routing.router.create_tab(jar="session-1")
        await asyncio.sleep(IDLE * 2)

        self.assertTrue(routing.private.running)
        self.assertEqual([None], routing.private.start_calls)

        await routing.router.close_tab(second.tab_id)
        await until(lambda: not routing.private.running)

        self.assertEqual([None], routing.private.stop_calls)
        self.assertEqual([], routing.main.stop_calls)
        self.assertEqual([], routing.main.recover_calls)
        self.assertEqual([], routing.closed)

        await routing.router.create_tab(jar="session-1")
        self.assertEqual([None, None], routing.private.start_calls)
        await routing.router.stop()

    async def test_a_lost_private_browser_drops_only_private_tabs(self) -> None:
        routing = Routing()
        await routing.router.start()
        main_tab = await routing.router.create_tab()
        first = await routing.router.create_tab(jar="session-1")
        second = await routing.router.create_tab(jar="session-2")

        routing.private.lose()
        await routing.private.emit_page_closed(first.tab_id)
        await until(lambda: routing.private.stop_calls)

        self.assertEqual({first.tab_id, second.tab_id}, set(routing.closed))
        self.assertEqual(frozenset(), routing.router.private_tab_ids())
        self.assertEqual([], routing.main.stop_calls)
        self.assertEqual([], routing.main.recover_calls)
        self.assertIn(main_tab.tab_id, routing.main.tabs)
        await routing.router.check_health()
        await routing.router.stop()

    async def test_a_crashed_private_operation_is_probed_and_retired(self) -> None:
        routing = Routing(supervision=SupervisionPolicy(probe_retry_pause=0.0))
        await routing.router.start()
        tab = await routing.router.create_tab(jar="session-1")
        routing.private.crash()

        with self.assertRaises(ProtocolError) as raised:
            await routing.router.get_title(tab.tab_id)

        self.assertEqual(BROWSER_CRASHED, raised.exception.code)
        await until(lambda: routing.private.stop_calls)
        self.assertEqual([tab.tab_id], routing.closed)
        self.assertEqual([], routing.main.stop_calls)
        self.assertEqual(0, routing.main.health_calls)
        await routing.router.stop()

    async def test_a_failed_start_backs_off_with_a_retry_hint(self) -> None:
        routing = Routing(supervision=SupervisionPolicy(initial_delay=60.0))
        await routing.router.start()
        routing.private.start_failures = 1

        with self.assertRaises(RuntimeError):
            await routing.router.create_tab(jar="session-1")
        with self.assertRaises(ProtocolError) as raised:
            await routing.router.create_tab(jar="session-1")

        self.assertEqual(BROWSER_UNAVAILABLE, raised.exception.code)
        self.assertIn("retry in about", raised.exception.detail)
        self.assertEqual([None], routing.private.start_calls)
        self.assertEqual([], routing.main.stop_calls)
        await routing.router.stop()

    async def test_stopping_and_recovering_end_the_private_browser(self) -> None:
        routing = Routing()
        await routing.router.start()
        await routing.router.create_tab(jar="session-1")

        await routing.router.recover()

        self.assertFalse(routing.private.running)
        self.assertEqual([None], routing.main.recover_calls)
        self.assertEqual(frozenset(), routing.router.private_tab_ids())

        await routing.router.create_tab(jar="session-1")
        routing.private.stop_failures = 1
        await routing.router.stop()
        self.assertEqual([None], routing.main.stop_calls)

        routing.main.stop_failures = 1
        with self.assertRaises(RuntimeError):
            await routing.router.stop()

    async def test_a_private_popup_is_private_and_stays_in_its_browser(self) -> None:
        routing = Routing()
        await routing.router.start()
        opener = await routing.router.create_tab(jar="session-1")

        popup = await routing.private.emit_page(opener.tab_id)

        (event,) = routing.opened
        self.assertTrue(event.private)
        self.assertEqual(opener.tab_id, event.opener_tab_id)
        self.assertTrue(routing.router.is_private(popup.tab_id))
        await routing.router.close_tab(popup.tab_id)
        self.assertEqual([popup.tab_id], routing.private.closed_tabs)
        await routing.router.stop()


class PrivateTabStateTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self.routing = Routing()
        await self.routing.router.start()
        self.tabs = TabState(
            self.routing.router,
            workspace_limit=8,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        self.routing.router.set_page_opened_handler(self.page_opened)
        await self.tabs.open()

    async def asyncTearDown(self) -> None:
        await self.routing.router.stop()

    async def page_opened(self, event: DriverPageOpened) -> None:
        await self.tabs.page_opened(event)

    async def test_a_private_tab_reopens_in_its_session_jar(self) -> None:
        tab = await self.tabs.create("session-1", private=True)
        await self.tabs.reclaim("session-1")

        reopened = await self.tabs.resolve("session-1", tab.tab_id, load=TabLoad.BLANK)

        self.assertEqual(tab.tab_id, reopened.tab_id)
        self.assertEqual(
            ["session-1", "session-1"], self.routing.private.create_tab_jars
        )
        (entry,) = await self.tabs.list_workspace_tabs("session-1")
        self.assertTrue(entry.private)
        (snapshot,) = await self.tabs.snapshots()
        self.assertTrue(snapshot.private)

    async def test_a_private_tab_reopens_at_its_last_url_after_reclaim_or_restart(
        self,
    ) -> None:
        tab = await self.tabs.create("session-1", private=True)
        await self.tabs.record_navigation(
            "session-1", DriverTab(tab.tab_id, "https://a.test/page", "")
        )

        await self.tabs.reclaim("session-1")
        reclaimed = await self.tabs.resolve(
            "session-1", tab.tab_id, load=TabLoad.RESTORED
        )
        await self.tabs.suspend()
        await self.routing.router.recover()
        await self.tabs.open()
        await self.tabs.resolve("session-1", tab.tab_id, load=TabLoad.RESTORED)

        self.assertEqual(["session-1"] * 3, self.routing.private.create_tab_jars)
        self.assertEqual(
            [
                (tab.tab_id, "https://a.test/page", LoadState.DOM_CONTENT_LOADED),
                (tab.tab_id, reclaimed.url, LoadState.DOM_CONTENT_LOADED),
            ],
            self.routing.private.navigation_calls,
        )
        self.assertEqual([], self.routing.main.navigation_calls)

    async def test_a_private_tab_stays_private_through_navigation_reclaim_and_restart(
        self,
    ) -> None:
        tab = await self.tabs.create("session-1", private=True)

        async def private() -> tuple[bool, bool]:
            (entry,) = await self.tabs.list_workspace_tabs("session-1")
            return entry.private, self.routing.router.is_private(tab.tab_id)

        await self.tabs.record_navigation(
            "session-1",
            await self.routing.router.navigate(
                tab.tab_id, "https://a.test/", wait_until=LoadState.DOM_CONTENT_LOADED
            ),
        )
        navigated = await private()
        await self.tabs.reclaim("session-1")
        await self.tabs.resolve("session-1", tab.tab_id, load=TabLoad.RESTORED)
        reclaimed = await private()
        await self.tabs.suspend()
        await self.routing.router.recover()
        await self.tabs.open()
        await self.tabs.resolve("session-1", tab.tab_id, load=TabLoad.RESTORED)
        restarted = await private()

        self.assertEqual([(True, True)] * 3, [navigated, reclaimed, restarted])
        self.assertEqual([], self.routing.main.create_tab_jars)

    async def test_temporary_private_tabs_open_in_the_session_jar(self) -> None:
        async with self.tabs.temporary("session-1", private=True) as tab:
            self.assertTrue(self.routing.router.is_private(tab.tab_id))

        self.assertEqual(["session-1"], self.routing.private.create_tab_jars)
        self.assertFalse(self.routing.router.is_private(tab.tab_id))

    async def test_a_private_popup_belongs_to_its_opener_session(self) -> None:
        opener = await self.tabs.create("session-1", private=True)

        popup = await self.routing.private.emit_page(opener.tab_id)

        entries = await self.tabs.list_workspace_tabs("session-1")
        self.assertEqual(
            {opener.tab_id: True, popup.tab_id: True},
            {entry.tab.tab_id: entry.private for entry in entries},
        )

    async def test_a_private_page_without_a_private_opener_is_closed(self) -> None:
        main_tab = await self.tabs.create("session-1")

        from_main = await self.routing.private.emit_page(main_tab.tab_id)
        unopened = await self.routing.private.emit_page(None)

        self.assertEqual(
            (main_tab.tab_id,),
            tuple(snapshot.tab.tab_id for snapshot in await self.tabs.snapshots()),
        )
        self.assertEqual(
            [from_main.tab_id, unopened.tab_id], self.routing.private.closed_tabs
        )
        self.assertEqual([], self.routing.main.closed_tabs)


class PrivateBrokerTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.main = LoadingDriver()
        self.private = FakePrivateDriver()
        for driver in (self.main, self.private):
            driver.script_results = no_article
            driver.page_signals = secret_signals
            driver.rendered_text = DriverRenderedText((DriverTextChunk("Page\n"),))

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(self, *, journaled: bool = False) -> Iterator[RunningBroker]:
        broker = Broker(
            self.root / "broker.sock",
            driver=PrivateBrowsing(self.main, self.private, idle_stop_seconds=IDLE),
            journal_factory=(
                (lambda: SQLiteJournal.open(self.root / "journal"))
                if journaled
                else None
            ),
        )
        with RunningBroker(broker) as running:
            yield running

    def arm_capture(self, operation: str) -> None:
        self.result(
            "diagnostics",
            "capture",
            "start",
            "--operation",
            operation,
            "--duration",
            "60s",
            "--next-failure",
        )

    def show_secret_page(self, driver: FakeDriver) -> None:
        driver.page_snapshot = DriverPageSnapshot(
            SECRET_URL,
            DriverSnapshotDocument(
                (DriverAccessibilityNode("heading", SECRET_HEADING, target=object()),)
            ),
        )

    def captures(self) -> list[bytes]:
        return [path.read_bytes() for path in (self.root / "capture").iterdir()]

    def fail_observed_snapshot(self, *, private: bool) -> None:
        driver = self.private if private else self.main
        self.show_secret_page(driver)
        with self.running(journaled=True) as running:
            self.result("tab", "new", *(("--private",) if private else ()), SECRET_URL)
            self.arm_capture("page.snapshot")
            gate = driver.block_snapshot()
            with ThreadPoolExecutor(1) as pool:
                snapshot = pool.submit(
                    run_cli, self.root, ("snapshot", "--json"), session="agent"
                )
                self.assertTrue(gate.entered.wait(HANG_GUARD_SECONDS))
                stopping = asyncio.run_coroutine_threadsafe(
                    running.broker._stop_browser(None), running.loop
                )
                deadline = time.monotonic() + HANG_GUARD_SECONDS
                while running.broker._browser_state.value != "stopped":
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.005)
                gate.release()
                completed = snapshot.result(HANG_GUARD_SECONDS)
                stopping.result(HANG_GUARD_SECONDS)
        self.assertEqual(
            "browser_state_changed", json.loads(completed.stdout)["error"]["code"]
        )

    def assert_no_secret_stored(self) -> None:
        stored = bytes_under(self.root)
        for needle in (SECRET_HEADING, "/private/path", "token=abc"):
            with self.subTest(stored=needle):
                self.assertNotIn(needle.encode(), stored)

    def assert_failure_journaled_without_artifact(self, operation: str) -> None:
        events = stored_events(self.root / "journal")
        self.assertIn(
            (RequestPhase.TERMINAL, EventOutcome.FAILED),
            [
                (event.phase, event.outcome)
                for event in events
                if isinstance(event, RequestEvent) and event.operation == operation
            ],
        )
        self.assertEqual(
            [(CapturePhase.FAILED, None), (CapturePhase.ARMED, None)],
            [
                (event.phase, event.artifact_id)
                for event in events
                if isinstance(event, CaptureEvent)
            ],
        )

    def assert_secret_captured(self) -> None:
        (capture,) = self.captures()
        for needle in (SECRET_HEADING, "/private/path", "token=abc"):
            with self.subTest(captured=needle):
                self.assertIn(needle.encode(), capture)

    def result(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"), session="agent")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def test_tab_new_private_opens_a_private_tab_that_lists_as_private(self) -> None:
        with self.running():
            self.result("tab", "list")
            created = self.result("tab", "new", "--private", "https://a.test/")
            listed = cast("list[dict[str, object]]", self.result("tab", "list")["tabs"])

        self.assertEqual([None], self.main.create_tab_jars)
        (jar,) = self.private.create_tab_jars
        self.assertIsNotNone(jar)
        self.assertEqual(
            [(created["tab_id"], "https://a.test/", LoadState.DOM_CONTENT_LOADED)],
            self.private.navigation_calls,
        )
        self.assertEqual(
            {"tab-1": False, created["tab_id"]: True},
            {tab["tab_id"]: tab.get("private", False) for tab in listed},
        )

    def test_a_private_page_load_journals_no_more_than_a_signed_in_one(self) -> None:
        def journaled(
            arguments: tuple[str, ...],
        ) -> tuple[list[dict[str, object]], bytes]:
            directory = self.root / "journal"
            broker = Broker(
                self.root / "broker.sock",
                driver=PrivateBrowsing(self.main, self.private, idle_stop_seconds=IDLE),
                journal_factory=lambda: SQLiteJournal.open(directory),
            )
            with RunningBroker(broker):
                self.result(*arguments)
            journal = SQLiteJournal.open(directory)
            scope = QueryScope.workspace(session_identity("agent").workspace_id)
            records = journal.query(scope, JournalQuery(limit=500)).records
            journal.close()
            stored = b"".join(path.read_bytes() for path in directory.iterdir())
            shutil.rmtree(directory)
            loads = [
                {
                    key: value
                    for key, value in project_record(record).items()
                    if key not in VOLATILE_RECORD_KEYS
                }
                for record in records
                if isinstance(record.event, PageLoadEvent)
            ]
            return loads, stored

        signed_in_loads, _ = journaled(("tab", "new", SECRET_URL))
        private_loads, stored = journaled(("tab", "new", "--private", SECRET_URL))

        self.assertEqual(1, len(signed_in_loads))
        self.assertEqual(signed_in_loads, private_loads)
        for needle in ("/private/path", "token=abc", SECRET_TITLE, SECRET_BODY):
            with self.subTest(stored=needle):
                self.assertNotIn(needle.encode(), stored)

    def test_a_site_cooling_down_after_a_signed_in_challenge_refuses_private_loads(
        self,
    ) -> None:
        cooling = "https://www.secret-host.example/next"
        with self.running(journaled=True):
            private_tab = str(
                self.result("tab", "new", "--private", "https://a.test/")["tab_id"]
            )
            self.result("tab", "new", SECRET_URL)
            opened, created, fetched = (
                json.loads(
                    run_cli(self.root, (*arguments, "--json"), session="agent").stdout
                )
                for arguments in (
                    ("open", cooling, "--tab", private_tab),
                    ("tab", "new", "--private", cooling),
                    ("fetch", "--private", cooling),
                )
            )

        (page,) = fetched["result"]["pages"]
        self.assertEqual(
            ["site_cooling_down"] * 3,
            [reply.get("error", {}).get("code") for reply in (opened, created, page)],
        )
        self.assertEqual(
            [(private_tab, "https://a.test/", LoadState.DOM_CONTENT_LOADED)],
            self.private.navigation_calls,
        )

    def test_a_private_tab_is_unknown_to_another_session(self) -> None:
        with self.running():
            created = self.result("tab", "new", "--private", "https://a.test/")
            navigations = list(self.private.navigation_calls)
            jars = list(self.private.create_tab_jars)
            completed = run_cli(
                self.root,
                ("get", "url", "--tab", str(created["tab_id"]), "--json"),
                session="other",
            )

        self.assertNotEqual(0, completed.returncode)
        self.assertEqual("not_found", json.loads(completed.stdout)["error"]["code"])
        self.assertEqual(navigations, self.private.navigation_calls)
        self.assertEqual(jars, self.private.create_tab_jars)
        self.assertEqual([], self.main.navigation_calls)

    def test_fetch_and_search_private_read_through_private_tabs(self) -> None:
        with self.running():
            self.result("fetch", "https://a.test/")
            self.result("fetch", "--private", "https://a.test/")
            completed = run_cli(
                self.root, ("search", "--private", "query", "--json"), session="agent"
            )

        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        self.assertEqual([None], self.main.create_tab_jars)
        self.assertGreaterEqual(len(self.private.create_tab_jars), 2)
        (jar,) = set(self.private.create_tab_jars)
        self.assertIsNotNone(jar)
        self.assertEqual(
            ["https://a.test/"],
            [url for _, url, _ in self.main.navigation_calls],
        )

    def test_a_failure_in_a_private_tab_leaves_its_page_in_no_capture(self) -> None:
        self.private.page_snapshot = DriverPageSnapshot(
            SECRET_URL,
            DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "heading", "private heading words", target=object()
                    ),
                )
            ),
        )
        with self.running(journaled=True):
            self.result("tab", "new", "--private", SECRET_URL)
            run_cli(
                self.root,
                (
                    "diagnostics",
                    "capture",
                    "start",
                    "--operation",
                    "page.get_title",
                    "--duration",
                    "60s",
                    "--next-failure",
                ),
            )
            self.private.title_fails = True
            run_cli(self.root, ("get", "title"), session="agent")
        stored = bytes_under(self.root)
        for needle in ("private heading words", "/private/path", "token=abc"):
            with self.subTest(stored=needle):
                self.assertNotIn(needle.encode(), stored)
        self.assert_failure_journaled_without_artifact("page.get_title")

    def test_a_failure_in_a_signed_in_tab_still_captures_its_page(self) -> None:
        self.show_secret_page(self.main)
        with self.running(journaled=True):
            self.result("tab", "new", SECRET_URL)
            self.arm_capture("page.get_title")
            self.main.title_fails = True
            completed = run_cli(self.root, ("get", "title"), session="agent")

        self.assertNotEqual(0, completed.returncode)
        self.assert_secret_captured()

    def test_a_failed_private_snapshot_leaves_what_it_observed_in_no_capture(
        self,
    ) -> None:
        self.fail_observed_snapshot(private=True)

        self.assert_no_secret_stored()
        self.assert_failure_journaled_without_artifact("page.snapshot")

    def test_a_failed_signed_in_snapshot_still_captures_what_it_observed(
        self,
    ) -> None:
        self.fail_observed_snapshot(private=False)

        self.assert_secret_captured()


if __name__ == "__main__":
    unittest.main()
