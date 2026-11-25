from __future__ import annotations

import asyncio
import unittest
from collections.abc import Awaitable, Callable

from betake.driver import DriverPageOpened, DriverTab
from betake.protocol import ProtocolError
from betake.protocol.errors import BROWSER_CRASHED, NOT_FOUND
from betake.tab_state import TabCloseResult, TabLoad, TabState
from tests.broker_test_support import FakeDriver


class TabStateTests(unittest.IsolatedAsyncioTestCase):
    async def test_tab_limit_error_reports_the_enforced_limit(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.create("workspace-1")

        with self.assertRaises(ProtocolError) as raised:
            await tabs.create("workspace-1")

        self.assertEqual("tab_limit_reached", raised.exception.code)
        self.assertEqual(
            "session already owns the maximum of 2 tabs", raised.exception.detail
        )

    async def test_clear_reports_the_owned_tab_ids_it_discards(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=3,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.create("workspace-2")
        await tabs.create("workspace-1")

        discarded = await tabs.clear()
        again = await tabs.clear()

        self.assertEqual(
            {"workspace-1": ("tab-1", "tab-3"), "workspace-2": ("tab-2",)}, discarded
        )
        self.assertEqual({}, again)

    async def test_snapshots_wait_for_external_last_tab_replacement(self) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        driver.tabs.pop("tab-1")
        replacement_gate = driver.block_create_tab()
        pending = tabs.begin_external_page_closed("tab-1")
        self.assertIsNotNone(pending)
        assert pending is not None
        await asyncio.sleep(0)
        self.assertTrue(await asyncio.to_thread(replacement_gate.entered.wait, 2))

        snapshots = asyncio.create_task(tabs.snapshots())
        await asyncio.sleep(0)
        self.assertFalse(snapshots.done())
        replacement_gate.release()

        await pending
        self.assertEqual(
            ("tab-2",),
            tuple(snapshot.tab.tab_id for snapshot in await snapshots),
        )

    async def test_external_replacement_failure_is_scoped_to_the_owner(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        driver.tabs.pop("tab-1")
        pending = tabs.begin_external_page_closed("tab-1")
        self.assertIsNotNone(pending)
        assert pending is not None
        await pending

        with self.assertRaisesRegex(RuntimeError, "fake tab creation failed"):
            await tabs.snapshots()
        with self.assertRaisesRegex(RuntimeError, "fake tab creation failed"):
            await tabs.resolve("workspace-1", "tab-1")
        with self.assertRaises(ProtocolError) as raised:
            await tabs.resolve("workspace-2", "tab-1")
        self.assertEqual("not_found", raised.exception.code)

    async def test_requested_close_records_close_before_replacement_failure(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        transitions = []
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")

        with self.assertRaisesRegex(RuntimeError, "fake tab creation failed"):
            await tabs.close_workspace_tab(
                "workspace-1", "tab-1", on_closed=transitions.append
            )

        self.assertEqual(1, len(transitions))
        self.assertEqual("tab-1", transitions[0].tab_id)
        self.assertFalse(transitions[0].replacement_created)
        self.assertIsNotNone(transitions[0].replacement_error)
        self.assertEqual({}, driver.tabs)

    async def test_resetting_during_an_abandoned_replacement_leaks_its_tab(
        self,
    ) -> None:
        for reset in (TabState.suspend, TabState.clear):
            with self.subTest(reset=reset.__name__):
                driver = FakeDriver()
                tabs, result = await self._reset_during_abandoned_replacement(
                    driver, reset
                )

                self.assertIsInstance(result.replacement_error, KeyError)
                self.assertIn("tab-2", driver.tabs)
                self.assertIsNone(await tabs.owner("tab-2"))
                self.assertNotIn(
                    "tab-2",
                    {
                        tab_id
                        for ids in (await tabs.remembered()).values()
                        for tab_id in ids
                    },
                )

    async def _reset_during_abandoned_replacement(
        self, driver: FakeDriver, reset: Callable[[TabState], Awaitable[object]]
    ) -> tuple[TabState, TabCloseResult]:
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        replacing: list[asyncio.Task[TabCloseResult]] = []
        create_tab = driver.create_tab

        async def tracked_create_tab(
            url: str | None = None,
            *,
            tab_id: str | None = None,
            jar: str | None = None,
        ) -> DriverTab:
            task = asyncio.current_task()
            assert task is not None
            replacing.append(task)
            return await create_tab(url, tab_id=tab_id, jar=jar)

        driver.create_tab = tracked_create_tab
        replacement_gate = driver.block_create_tab()
        closing = asyncio.create_task(tabs.close_workspace_tab("workspace-1", "tab-1"))
        self.assertTrue(await asyncio.to_thread(replacement_gate.entered.wait, 2))
        closing.cancel()
        await asyncio.sleep(0)
        closing.cancel()
        with self.assertRaises(asyncio.CancelledError):
            await closing

        await reset(tabs)
        replacement_gate.release()
        return tabs, await replacing[0]

    async def test_creation_retries_after_close_before_ownership_assignment(
        self,
    ) -> None:
        driver = FakeDriver()
        closed = False
        tabs: TabState

        async def close_before_assignment(_workspace_id: str, tab_id: str) -> None:
            nonlocal closed
            if not closed:
                closed = True
                driver.tabs.pop(tab_id, None)
                self.assertIsNone(tabs.begin_external_page_closed(tab_id))

        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
            before_ownership_assignment=close_before_assignment,
        )
        await tabs.open()

        created = await tabs.create("workspace-1")

        self.assertEqual("tab-2", created.tab_id)
        self.assertEqual(
            ("tab-2",),
            tuple(snapshot.tab.tab_id for snapshot in await tabs.snapshots()),
        )
        self.assertEqual({"tab-2"}, set(driver.tabs))

    async def test_page_opened_does_not_record_a_popup_closed_during_title_wait(
        self,
    ) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        opener = await tabs.create("workspace-1")
        popup = driver._new_tab("https://popup.test/", "Popup")
        driver.tabs.pop(popup.tab_id, None)
        self.assertIsNone(tabs.begin_external_page_closed(popup.tab_id))

        await tabs.page_opened(DriverPageOpened(popup, opener.tab_id))

        self.assertEqual(
            (opener.tab_id,),
            tuple(snapshot.tab.tab_id for snapshot in await tabs.snapshots()),
        )
        self.assertEqual({opener.tab_id}, set(driver.tabs))

    async def test_openerless_pages_are_closed(self) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        stray = driver._new_tab("https://stray.test/", "Stray")

        warning = await tabs.page_opened(DriverPageOpened(stray, None))
        unmatched = driver._new_tab("https://unmatched.test/", "Unmatched")
        await tabs.page_opened(DriverPageOpened(unmatched, "tab-missing"))

        self.assertIsNone(warning)
        self.assertEqual(
            ("tab-1",),
            tuple(snapshot.tab.tab_id for snapshot in await tabs.snapshots()),
        )
        self.assertEqual({"tab-1"}, set(driver.tabs))

    async def test_a_stray_page_already_gone_is_not_an_error_but_a_failed_close_is(
        self,
    ) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        failures = iter(
            (
                ProtocolError(NOT_FOUND, "the tab is gone"),
                ProtocolError(BROWSER_CRASHED, "the browser is not running"),
            )
        )

        async def failing_close(tab_id: str) -> None:
            raise next(failures)

        driver.close_tab = failing_close
        gone = driver._new_tab("https://gone.test/", "Gone")
        stuck = driver._new_tab("https://stuck.test/", "Stuck")

        self.assertIsNone(await tabs.page_opened(DriverPageOpened(gone, None)))
        with self.assertRaises(ProtocolError) as raised:
            await tabs.page_opened(DriverPageOpened(stuck, None))

        self.assertEqual(BROWSER_CRASHED, raised.exception.code)
        self.assertEqual((), await tabs.snapshots())

    async def test_failed_ownership_assignment_closes_the_created_tab(self) -> None:
        driver = FakeDriver()

        async def fail_assignment(_workspace_id: str, _tab_id: str) -> None:
            raise RuntimeError("ownership assignment failed")

        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
            before_ownership_assignment=fail_assignment,
        )
        await tabs.open()

        with self.assertRaisesRegex(RuntimeError, "ownership assignment failed"):
            await tabs.create("workspace-1")

        self.assertEqual({}, driver.tabs)

    async def test_clearing_tabs_fences_late_page_creation(self) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.clear()

        with self.assertRaises(ProtocolError) as raised:
            await tabs.create("workspace-1")

        self.assertEqual("browser_state_changed", raised.exception.code)

    async def test_a_tab_lists_where_its_own_navigation_took_it(self) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.create("workspace-1")
        driver.tabs["tab-1"] = DriverTab("tab-1", "https://site.test/next", "")
        driver.title = "Next page"
        tabs.navigated("tab-1", "https://site.test/next")

        listed = await tabs.list_workspace_tabs("workspace-1")
        again = await tabs.list_workspace_tabs("workspace-1")

        self.assertEqual(
            [
                ("tab-1", "https://site.test/next", "Next page"),
                ("tab-2", "about:blank", ""),
            ],
            [(entry.tab.tab_id, entry.tab.url, entry.tab.title) for entry in listed],
        )
        self.assertEqual(listed, again)
        self.assertEqual(["tab-1"], driver.get_title_calls)

    async def test_suspended_tabs_keep_their_ids_and_reopen_under_them(self) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=3,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.create("workspace-2")
        await tabs.create("workspace-1")
        await tabs.suspend()
        driver.tabs.clear()
        await tabs.open()

        remembered = await tabs.remembered()
        listed = await tabs.list_workspace_tabs("workspace-1")
        snapshots = await tabs.snapshots()
        reopened = await tabs.resolve("workspace-1", "tab-1")

        self.assertEqual(
            {"workspace-1": ("tab-1", "tab-3"), "workspace-2": ("tab-2",)}, remembered
        )
        self.assertEqual(
            [("tab-1", False, False), ("tab-3", True, False)],
            [(entry.tab.tab_id, entry.current, entry.loaded) for entry in listed],
        )
        self.assertEqual((), snapshots)
        self.assertEqual("tab-1", reopened.tab_id)
        self.assertEqual({"tab-1"}, set(driver.tabs))

    async def test_deferred_resolution_does_not_reopen_a_suspended_tab(self) -> None:
        driver = FakeDriver()
        tabs = TabState(
            driver,
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.suspend()
        driver.tabs.clear()
        await tabs.open()

        located = await tabs.resolve("workspace-1", None, load=TabLoad.DEFERRED)

        self.assertEqual("tab-1", located.tab_id)
        self.assertEqual({}, driver.tabs)
        self.assertEqual(1, driver.create_tab_calls)

    async def test_suspended_tabs_cannot_reopen_before_the_browser_accepts_pages(
        self,
    ) -> None:
        tabs = TabState(
            FakeDriver(),
            workspace_limit=2,
            on_tab_invalidated=lambda _owner, _tab: None,
        )
        await tabs.open()
        await tabs.create("workspace-1")
        await tabs.suspend()

        with self.assertRaises(ProtocolError) as raised:
            await tabs.resolve("workspace-1", "tab-1")

        self.assertEqual("browser_state_changed", raised.exception.code)


if __name__ == "__main__":
    unittest.main()
