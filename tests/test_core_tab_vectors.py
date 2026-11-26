from __future__ import annotations

import asyncio
import unittest
from collections.abc import Sequence
from typing import Any, cast

from betake.driver import DriverPageOpened, DriverTab, LoadState
from betake.protocol import ProtocolError
from betake.protocol.errors import BROWSER_CRASHED, NOT_FOUND
from betake.tab_state import TabCloseResult, TabLoad, TabState, WorkspaceTab
from tests.core_vectors import assert_recorded

MODULE = "tests.test_core_tab_vectors"
ONE = "session-default"
TWO = "session-00112233445566778899aabbccddeeff"
BLANK = "about:blank"
LOADS = {
    "deferred": TabLoad.DEFERRED,
    "blank": TabLoad.BLANK,
    "restored": TabLoad.RESTORED,
}

type Step = Sequence[Any]
type Record = dict[str, Any]


def shown_error(error: BaseException) -> dict[str, str]:
    protocol = cast("ProtocolError", error)
    return {"code": protocol.code, "detail": protocol.detail}


def shown_tab(tab: DriverTab) -> dict[str, str]:
    return {"tab": tab.tab_id, "url": tab.url, "title": tab.title}


def shown_close(result: TabCloseResult | None) -> dict[str, object] | None:
    if result is None:
        return None
    error = result.replacement_error
    return {
        "tab": result.tab_id,
        "owner": result.workspace_id,
        "current": result.current_tab_id,
        "replacement_created": result.replacement_created,
        "current_changed": result.current_tab_changed,
        "replacement_error": None if error is None else shown_error(error),
    }


def shown_listed(entry: WorkspaceTab) -> dict[str, object]:
    return {
        **shown_tab(entry.tab),
        "current": entry.current,
        "loaded": entry.loaded,
        "private": entry.private,
    }


class ScriptedDriver:
    def __init__(self, recorder: Recorder) -> None:
        self._recorder = recorder
        self.tabs: dict[str, DriverTab] = {}
        self.next_tab = 1
        self.create_failures: list[ProtocolError] = []
        self.navigate_failures: list[ProtocolError] = []
        self.close_failures: list[ProtocolError] = []

    def _log(self, effect: object) -> None:
        self._recorder.effect(effect)

    def _shown(self, tab_id: str) -> DriverTab:
        tab = self.tabs.get(tab_id)
        if tab is None:
            raise ProtocolError(NOT_FOUND, "tab was not found")
        return tab

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        if url is not None:
            raise AssertionError("tab state never opens a page at an address")
        self._log({"create": {"tab": tab_id, "jar": jar}})
        if self.create_failures:
            raise self.create_failures.pop(0)
        if tab_id is None:
            tab_id = f"tab-{self.next_tab}"
            self.next_tab += 1
        tab = DriverTab(tab_id, BLANK, "")
        self.tabs[tab_id] = tab
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        if wait_until is not LoadState.DOM_CONTENT_LOADED:
            raise AssertionError("a restore waits for the document")
        self._log({"navigate": {"tab": tab_id, "url": url}})
        if self.navigate_failures:
            raise self.navigate_failures.pop(0)
        self._shown(tab_id)
        tab = DriverTab(tab_id, url, f"Page at {url}")
        self.tabs[tab_id] = tab
        return tab

    async def get_url(self, tab_id: str) -> str:
        self._log({"get_url": tab_id})
        return self._shown(tab_id).url

    async def get_title(self, tab_id: str) -> str:
        self._log({"get_title": tab_id})
        return self._shown(tab_id).title

    async def close_tab(self, tab_id: str) -> None:
        self._log({"close": tab_id})
        if self.close_failures:
            raise self.close_failures.pop(0)
        self._shown(tab_id)
        del self.tabs[tab_id]


class Recorder:
    def __init__(self, limit: int) -> None:
        self.records: list[Record] = []
        self.driver = ScriptedDriver(self)
        self.before_assignment: list[str] = []
        self.confirmations: list[bool] = []
        self.gate: asyncio.Event | None = None
        self.held: asyncio.Task[TabCloseResult | None] | None = None
        self.tabs = TabState(
            cast("Any", self.driver),
            workspace_limit=limit,
            on_tab_invalidated=lambda owner, tab: self.effect(
                {"invalidated": {"owner": owner, "tab": tab}}
            ),
            on_tab_opened=lambda owner: self.effect({"opened": owner}),
            before_ownership_assignment=self._before_assignment,
            confirm_page_close=self._confirm_page_close,
        )

    def effect(self, effect: object) -> None:
        self.records[-1]["effects"].append(effect)

    async def _before_assignment(self, owner: str, tab_id: str) -> None:
        if not self.before_assignment:
            return
        action = self.before_assignment.pop(0)
        self.effect({"before_assignment": {"owner": owner, "tab": tab_id}})
        if action == "fail":
            raise ProtocolError(BROWSER_CRASHED, "the browser crashed")
        self.driver.tabs.pop(tab_id, None)
        if self.tabs.begin_external_page_closed(tab_id) is not None:
            raise AssertionError("an unrecorded page has no close to reconcile")

    async def _confirm_page_close(self) -> bool:
        if self.gate is not None:
            await self.gate.wait()
        return self.confirmations.pop(0) if self.confirmations else True

    def state(self) -> dict[str, object]:
        tabs = cast("Any", self.tabs)
        return {
            "accepting": tabs._accepting_pages,
            "records": [
                {
                    **shown_tab(record.tab),
                    "owner": record.owner,
                    "slot": (
                        "unloaded"
                        if not record.loaded
                        else "restoring"
                        if record.restoring
                        else "loaded"
                    ),
                    "last_url": record.last_url,
                    "private": record.private,
                    "temporary": record.temporary,
                }
                for record in tabs._records.values()
            ],
            "owned": [
                [owner, list(ids)] for owner, ids in tabs._workspace_tab_ids.items()
            ],
            "current": dict(sorted(tabs._current_tabs.items())),
            "reserved": dict(sorted(tabs._reserved_creations.items())),
            "expected_closes": sorted(tabs._expected_page_closes),
            "closed_before_recording": sorted(tabs._closed_before_recording),
            "external_closes": sorted(tabs._external_page_close_tasks),
            "replacement_failures": [
                [owner, shown_error(error)]
                for owner, error in tabs._external_replacement_failures.items()
            ],
            "close_failures": {
                tab: [owner, shown_error(error)]
                for tab, (owner, error) in sorted(
                    tabs._external_page_close_failures.items()
                )
            },
        }

    async def run(self, step: Step) -> None:
        record: Record = {"step": list(step), "effects": []}
        self.records.append(record)
        try:
            record["result"] = await self._perform(step)
        except ProtocolError as error:
            record["error"] = shown_error(error)
        for _ in range(5):
            await asyncio.sleep(0)
        record["after"] = self.state()

    async def _perform(self, step: Step) -> object:
        tabs = self.tabs
        driver = self.driver
        match step:
            case ["open"]:
                await tabs.open()
            case ["create", owner, private]:
                return shown_tab(await tabs.create(owner, private=private))
            case ["resolve", owner, requested, load]:
                return shown_tab(await tabs.resolve(owner, requested, load=LOADS[load]))
            case ["select", owner, requested]:
                return shown_tab(await tabs.select(owner, requested))
            case ["list", owner]:
                return [
                    shown_listed(entry)
                    for entry in await tabs.list_workspace_tabs(owner)
                ]
            case ["record_navigation", owner, tab_id, url, title]:
                driver.tabs[tab_id] = DriverTab(tab_id, url, title)
                await tabs.record_navigation(owner, DriverTab(tab_id, url, title))
            case ["navigated", tab_id, url]:
                tabs.navigated(tab_id, url)
            case ["browser_shows", tab_id, url, title]:
                driver.tabs[tab_id] = DriverTab(tab_id, url, title)
            case ["vanish", tab_id]:
                driver.tabs.pop(tab_id, None)
            case ["fail_next", "create" | "navigate" | "close" as call, code]:
                failures = {
                    "create": driver.create_failures,
                    "navigate": driver.navigate_failures,
                    "close": driver.close_failures,
                }[call]
                failures.append(ProtocolError(code, f"the {call} failed"))
            case ["before_assignment", action]:
                self.before_assignment.append(action)
            case ["confirm", confirmed]:
                self.confirmations.append(confirmed)
            case ["page_opened", tab_id, opener, private]:
                popup = DriverTab(tab_id, "https://popup.example/", "Popup")
                driver.tabs[tab_id] = popup
                warning = await tabs.page_opened(
                    DriverPageOpened(popup, opener, private)
                )
                if warning is None:
                    return None
                return {
                    "owner": warning.workspace_id,
                    "tab": warning.tab_id,
                    "opener": warning.opener_tab_id,
                    "limit": warning.limit,
                }
            case ["external_close", tab_id]:
                driver.tabs.pop(tab_id, None)
                task = tabs.begin_external_page_closed(tab_id)
                if task is None:
                    return "ignored"
                return shown_close(await task)
            case ["hold_external_close", tab_id]:
                driver.tabs.pop(tab_id, None)
                self.gate = asyncio.Event()
                task = tabs.begin_external_page_closed(tab_id)
                if task is None:
                    self.gate = None
                    return "ignored"
                self.held = task
                return "held"
            case ["release_close"]:
                assert self.gate is not None and self.held is not None
                self.gate.set()
                result = await self.held
                self.gate = None
                self.held = None
                return shown_close(result)
            case ["close", owner, requested]:
                return shown_close(await tabs.close_workspace_tab(owner, requested))
            case ["temporary", owner, private]:
                async with tabs.temporary(owner, private=private) as tab:
                    self.effect({"inside": self.state()})
                    return shown_tab(tab)
            case ["snapshots"]:
                return [
                    {
                        **shown_tab(snapshot.tab),
                        "owner": snapshot.owner,
                        "current": snapshot.current,
                        "private": snapshot.private,
                    }
                    for snapshot in await tabs.snapshots()
                ]
            case ["clear"]:
                return [
                    [owner, list(ids)] for owner, ids in (await tabs.clear()).items()
                ]
            case ["suspend"]:
                await tabs.suspend()
            case ["reclaim", owner]:
                return list(await tabs.reclaim(owner))
            case ["forget", owner]:
                await tabs.forget(owner)
            case ["remembered"]:
                return [
                    [owner, list(ids)]
                    for owner, ids in (await tabs.remembered()).items()
                ]
            case ["loaded_workspaces"]:
                return sorted(await tabs.loaded_workspaces())
            case ["is_public", owner, tab_id]:
                return tabs.is_public(owner, tab_id)
            case ["owner_of", tab_id]:
                return tabs.owner_of(tab_id)
            case ["current_tab", owner]:
                return tabs.current_tab_id(owner)
            case _:
                raise AssertionError(f"no such step: {step!r}")
        return None


def recorded(limit: int, steps: Sequence[Step]) -> list[Record]:
    async def run() -> list[Record]:
        recorder = Recorder(limit)
        for step in steps:
            await recorder.run(step)
        return recorder.records

    return asyncio.run(run())


SCENARIOS: tuple[tuple[str, int, tuple[Step, ...]], ...] = (
    (
        "closed_until_opened",
        2,
        (
            ["create", ONE, False],
            ["resolve", ONE, None, "restored"],
            ["temporary", ONE, False],
            ["page_opened", "tab-90", None, False],
            ["external_close", "tab-90"],
            ["open"],
            ["resolve", ONE, None, "restored"],
        ),
    ),
    (
        "first_resolve_creates_the_current_tab",
        3,
        (
            ["open"],
            ["current_tab", ONE],
            ["resolve", ONE, None, "restored"],
            ["resolve", ONE, None, "deferred"],
            ["resolve", ONE, "tab-1", "restored"],
            ["resolve", ONE, "tab-9", "restored"],
            ["resolve", TWO, "tab-1", "restored"],
            ["owner_of", "tab-1"],
            ["owner_of", "tab-9"],
            ["is_public", ONE, "tab-1"],
            ["is_public", TWO, "tab-1"],
        ),
    ),
    (
        "the_limit_counts_owned_tabs",
        2,
        (
            ["open"],
            ["create", ONE, False],
            ["create", ONE, True],
            ["create", ONE, False],
            ["create", TWO, False],
            ["is_public", ONE, "tab-2"],
            ["clear"],
            ["clear"],
            ["create", ONE, False],
        ),
    ),
    (
        "select_and_list",
        4,
        (
            ["open"],
            ["create", ONE, False],
            ["create", ONE, False],
            ["create", TWO, False],
            ["current_tab", ONE],
            ["select", ONE, "tab-1"],
            ["select", ONE, "tab-3"],
            ["record_navigation", ONE, "tab-1", "https://one.example/a", "A"],
            ["list", ONE],
            ["browser_shows", "tab-1", "https://one.example/b", "B"],
            ["navigated", "tab-1", "https://one.example/b"],
            ["list", ONE],
            ["navigated", "tab-2", "https://one.example/c"],
            ["vanish", "tab-2"],
            ["list", ONE],
            ["snapshots"],
            ["record_navigation", TWO, "tab-1", "https://two.example/", "Two"],
        ),
    ),
    (
        "closing_tabs_moves_the_current_tab",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["create", ONE, False],
            ["create", ONE, False],
            ["select", ONE, "tab-2"],
            ["close", ONE, "tab-1"],
            ["close", ONE, "tab-2"],
            ["close", TWO, "tab-3"],
            ["close", ONE, "tab-3"],
            ["list", ONE],
            ["fail_next", "close", BROWSER_CRASHED],
            ["close", ONE, "tab-4"],
            ["remembered"],
        ),
    ),
    (
        "replacing_the_last_tab_fails",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["fail_next", "create", BROWSER_CRASHED],
            ["close", ONE, "tab-1"],
            ["resolve", ONE, None, "restored"],
            ["remembered"],
            ["create", TWO, False],
            ["fail_next", "create", BROWSER_CRASHED],
            ["external_close", "tab-3"],
            ["resolve", TWO, None, "deferred"],
            ["resolve", TWO, "tab-3", "deferred"],
            ["resolve", ONE, "tab-3", "deferred"],
            ["snapshots"],
            ["create", TWO, False],
            ["resolve", TWO, None, "deferred"],
            ["forget", TWO],
            ["snapshots"],
        ),
    ),
    (
        "external_closes",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["create", ONE, False],
            ["external_close", "tab-2"],
            ["external_close", "tab-2"],
            ["external_close", "tab-9"],
            ["resolve", ONE, None, "deferred"],
            ["confirm", False],
            ["external_close", "tab-1"],
            ["external_close", "tab-1"],
            ["resolve", ONE, None, "deferred"],
            ["snapshots"],
        ),
    ),
    (
        "a_held_external_close",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["create", ONE, False],
            ["hold_external_close", "tab-2"],
            ["external_close", "tab-2"],
            ["current_tab", ONE],
            ["page_opened", "tab-90", "tab-2", False],
            ["release_close"],
            ["create", TWO, False],
            ["hold_external_close", "tab-3"],
            ["release_close"],
            ["snapshots"],
        ),
    ),
    (
        "popups_join_their_opener",
        2,
        (
            ["open"],
            ["create", ONE, False],
            ["page_opened", "tab-90", "tab-1", False],
            ["page_opened", "tab-91", "tab-1", False],
            ["page_opened", "tab-92", "tab-1", True],
            ["page_opened", "tab-93", "tab-77", False],
            ["page_opened", "tab-94", None, False],
            ["vanish", "tab-95"],
            ["page_opened", "tab-95", None, False],
            ["fail_next", "close", BROWSER_CRASHED],
            ["page_opened", "tab-96", None, False],
            ["create", TWO, True],
            ["page_opened", "tab-97", "tab-2", True],
            ["page_opened", "tab-98", "tab-2", False],
            ["external_close", "tab-99"],
            ["page_opened", "tab-99", "tab-1", False],
            ["snapshots"],
            ["list", TWO],
        ),
    ),
    (
        "temporary_tabs",
        1,
        (
            ["open"],
            ["create", ONE, False],
            ["temporary", ONE, False],
            ["temporary", TWO, True],
            ["fail_next", "create", BROWSER_CRASHED],
            ["temporary", ONE, False],
            ["snapshots"],
        ),
    ),
    (
        "assignment_waits_on_the_hook",
        2,
        (
            ["open"],
            ["before_assignment", "close"],
            ["create", ONE, False],
            ["before_assignment", "fail"],
            ["create", ONE, False],
            ["before_assignment", "close"],
            ["resolve", TWO, None, "restored"],
            ["remembered"],
        ),
    ),
    (
        "suspended_tabs_reopen_under_their_ids",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["record_navigation", ONE, "tab-1", "https://one.example/", "One"],
            ["create", ONE, True],
            ["record_navigation", ONE, "tab-2", "https://private.example/", "Hidden"],
            ["create", ONE, False],
            ["suspend"],
            ["resolve", ONE, "tab-1", "restored"],
            ["snapshots"],
            ["loaded_workspaces"],
            ["remembered"],
            ["open"],
            ["resolve", ONE, "tab-1", "deferred"],
            ["list", ONE],
            ["resolve", ONE, "tab-1", "restored"],
            ["resolve", ONE, "tab-2", "restored"],
            ["resolve", ONE, "tab-3", "restored"],
            ["list", ONE],
            ["resolve", ONE, "tab-3", "blank"],
            ["snapshots"],
            ["loaded_workspaces"],
        ),
    ),
    (
        "a_failed_restore_leaves_the_tab_unloaded",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["record_navigation", ONE, "tab-1", "https://one.example/", "One"],
            ["suspend"],
            ["open"],
            ["fail_next", "navigate", BROWSER_CRASHED],
            ["resolve", ONE, "tab-1", "restored"],
            ["fail_next", "create", BROWSER_CRASHED],
            ["resolve", ONE, "tab-1", "restored"],
            ["record_navigation", ONE, "tab-1", "https://one.example/next", "Next"],
            ["resolve", ONE, "tab-1", "restored"],
            ["external_close", "tab-1"],
            ["snapshots"],
        ),
    ),
    (
        "reclaim_and_forget",
        3,
        (
            ["open"],
            ["create", ONE, False],
            ["record_navigation", ONE, "tab-1", "https://one.example/", "One"],
            ["create", ONE, False],
            ["create", TWO, False],
            ["vanish", "tab-2"],
            ["reclaim", ONE],
            ["reclaim", ONE],
            ["loaded_workspaces"],
            ["list", ONE],
            ["external_close", "tab-1"],
            ["close", ONE, "tab-1"],
            ["resolve", ONE, None, "restored"],
            ["fail_next", "close", BROWSER_CRASHED],
            ["reclaim", ONE],
            ["forget", ONE],
            ["remembered"],
            ["resolve", ONE, None, "deferred"],
            ["forget", TWO],
            ["clear"],
        ),
    ),
)


def vectors() -> dict[str, object]:
    return {
        "scenarios": [
            {"name": name, "limit": limit, "steps": recorded(limit, steps)}
            for name, limit, steps in SCENARIOS
        ]
    }


class CoreTabVectorTests(unittest.TestCase):
    def test_the_recorded_tab_steps_are_what_python_decides(self) -> None:
        assert_recorded(self, "tabs.json", MODULE, vectors())


if __name__ == "__main__":
    unittest.main()
