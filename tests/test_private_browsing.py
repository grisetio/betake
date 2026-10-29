from __future__ import annotations

import asyncio
import json
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverPageOpened,
    DriverRenderedText,
    DriverTextChunk,
    LoadState,
)
from live_web.private_browsing import PrivateBrowsing
from live_web.protocol.errors import (
    BROWSER_CRASHED,
    BROWSER_UNAVAILABLE,
    INVALID_TARGET,
    ProtocolError,
)
from live_web.supervision import SupervisionPolicy
from live_web.tab_state import TabLoad, TabState
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
    seed_credential_file,
)

IDLE: float = 0.05
FIRST_PRIVATE_TAB: int = 101


class FakePrivateDriver(FakeDriver):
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

    async def test_temporary_private_tabs_open_in_the_session_jar(self) -> None:
        async with self.tabs.temporary("session-1", private=True) as tab:
            self.assertTrue(self.routing.router.is_private(tab.tab_id))

        self.assertEqual(["session-1"], self.routing.private.create_tab_jars)
        self.assertFalse(self.routing.router.is_private(tab.tab_id))

    async def test_a_private_tab_cannot_be_released(self) -> None:
        tab = await self.tabs.create("session-1", private=True)

        with self.assertRaises(ProtocolError) as raised:
            await self.tabs.release(tab.tab_id)

        self.assertEqual(INVALID_TARGET, raised.exception.code)
        self.assertEqual("session-1", await self.tabs.owner(tab.tab_id))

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
        self.main = FakeDriver()
        self.private = FakePrivateDriver()
        for driver in (self.main, self.private):
            driver.script_results = no_article
            driver.rendered_text = DriverRenderedText((DriverTextChunk("Page\n"),))
        self.admin_path = seed_credential_file(
            self.root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
        )

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(self) -> Iterator[None]:
        broker = Broker(
            self.root / "broker.sock",
            driver=PrivateBrowsing(self.main, self.private, idle_stop_seconds=IDLE),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
        )
        with RunningBroker(broker):
            yield

    def result(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"), session="agent")
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def admin(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(
            self.root, ("admin", *arguments, "--json"), credential_path=self.admin_path
        )
        return json.loads(completed.stdout)

    def test_tab_new_private_opens_a_private_tab_that_lists_as_private(self) -> None:
        with self.running():
            self.result("tab", "list")
            created = self.result("tab", "new", "--private", "https://a.test/")
            listed = cast("list[dict[str, object]]", self.result("tab", "list")["tabs"])
            admin_listed = cast(
                "list[dict[str, object]]",
                cast("dict[str, object]", self.admin("tab", "list")["result"])["tabs"],
            )
            released = self.admin("tab", "release", str(created["tab_id"]))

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
        self.assertEqual(
            {"tab-1": False, created["tab_id"]: True},
            {tab["tab_id"]: tab.get("private", False) for tab in admin_listed},
        )
        self.assertEqual("failed", released["status"])
        self.assertEqual(
            INVALID_TARGET, cast("dict[str, object]", released["error"])["code"]
        )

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


if __name__ == "__main__":
    unittest.main()
