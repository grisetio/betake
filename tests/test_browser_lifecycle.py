from __future__ import annotations

import asyncio
import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from concurrent.futures import CancelledError
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    DriverTab,
    VisibleInputMarker,
)
from live_web.observation import ObservationEngine
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_command_request,
    receive_message,
)


class _CrashingObservationDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.crash_failures = 0
        self.crashed = threading.Event()

    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        if self.crash_failures:
            self.crash_failures -= 1
            self.crashed.set()
            raise RuntimeError("fake browser crashed")
        return self.title


class _CloseEventDriver(FakeDriver):
    async def close_tab(self, tab_id: str) -> None:
        await super().close_tab(tab_id)
        if self.page_closed_handler is not None:
            self.page_closed_handler(tab_id)


class _CloseSeededTabDuringStartingDriver(FakeDriver):
    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab = await super().create_tab(url)
        if self.create_tab_calls == 2:
            await self.emit_page_closed("tab-1")
        return tab


class _CloseSeededTabDuringRecoveryDriver(FakeDriver):
    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab = await super().create_tab(url)
        if self.recover_calls and self.create_tab_calls == 4:
            await self.emit_page_closed("tab-3")
        return tab


class _CloseCreatedTabDriver(FakeDriver):
    def __init__(self, close_on_calls: set[int]) -> None:
        super().__init__()
        self.close_on_calls = close_on_calls

    async def create_tab(self, url: str | None = None) -> DriverTab:
        tab = await super().create_tab(url)
        if self.create_tab_calls in self.close_on_calls:
            await self.emit_page_closed(tab.tab_id)
        return tab


class _GatedDispositionDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.disposition_gate = _DriverGate()

    async def dispose_workspace_tabs(
        self, workspace_id: str, tab_ids: tuple[str, ...], disposition: str
    ) -> None:
        await super().dispose_workspace_tabs(workspace_id, tab_ids, disposition)
        for tab_id in tab_ids:
            self.tabs.pop(tab_id, None)
        await self.disposition_gate.wait()


class _GatedCloseDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.close_gate = _DriverGate()

    async def close_tab(self, tab_id: str) -> None:
        await super().close_tab(tab_id)
        if self.page_closed_handler is not None:
            self.page_closed_handler(tab_id)
        await self.close_gate.wait()


class _CrashingActionDriver(FakeDriver):
    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        raise RuntimeError("fake browser crashed after visible input")


class BrowserLifecycleContractTests(unittest.TestCase):
    administrator_credential = "browser-lifecycle-administrator"
    workspace_credential = "browser-lifecycle-workspace"

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        observations: ObservationEngine | None = None,
        credentials: tuple[WorkspaceCredential, ...] | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=credentials
            or (
                WorkspaceCredential.create(
                    principal="workspace-principal",
                    workspace_id="workspace-1",
                    credential=self.workspace_credential,
                ),
            ),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="local-administrator",
                    credential=self.administrator_credential,
                ),
            ),
            driver=driver,
            observations=observations,
        )

    def request(
        self,
        root: Path,
        credential: str,
        operation: str,
        *,
        request_id: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        with open_command_request(
            root / "broker.sock",
            credential,
            request_id=request_id,
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual(
                {"type": "accepted", "request_id": request_id},
                receive_message(connection),
            )
            return receive_message(connection)

    def test_new_broker_reports_stopped_without_starting_the_driver(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-stopped",
                )

        self.assertEqual(
            {
                "type": "result",
                "request_id": "status-stopped",
                "status": "succeeded",
                "result": {
                    "broker_state": "running",
                    "browser_state": "stopped",
                },
            },
            status,
        )
        self.assertEqual([], driver.start_calls)

    def test_workspace_browser_request_while_stopped_returns_not_running(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver("https://example.test/")
            with RunningBroker(self.broker(root, driver), start_browser=False):
                result = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="get-while-stopped",
                )

        self.assertEqual("failed", result["status"])
        error = cast("Mapping[str, object]", result["error"])
        self.assertEqual("not_running", error["code"])
        self.assertEqual([], driver.start_calls)
        self.assertEqual([], driver.get_url_calls)
        self.assertEqual({}, driver.tabs)

    def test_start_retries_a_tab_closed_before_ownership_assignment(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseCreatedTabDriver({1})
            with RunningBroker(self.broker(root, driver), start_browser=False):
                started = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-retries-closed-created-tab",
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-start-retry",
                )

        self.assertEqual("succeeded", started["status"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-2"}, set(driver.tabs))

    def test_recovery_retries_a_tab_closed_before_ownership_assignment(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseCreatedTabDriver({2})
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-retry",
                )
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                recovering.result(2)
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-recovery-retry",
                )

        self.assertEqual(["tab-3"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-3"}, set(driver.tabs))

    def test_administrator_start_launches_and_seeds_each_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                started = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-browser",
                )
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-running",
                )
                page = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="get-after-start",
                )

        self.assertEqual("succeeded", started["status"])
        self.assertEqual({}, started["result"])
        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("running", status_result["browser_state"])
        self.assertEqual({"url": "about:blank"}, page["result"])
        self.assertEqual([None], driver.start_calls)
        self.assertEqual(2, driver.next_tab)

    def test_observation_crash_recovers_with_fresh_tabs_and_invalid_refs(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingObservationDriver()
            driver.page_snapshot = DriverPageSnapshot(
                url="about:blank",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", "Save", target=object(), interactive=True
                        ),
                    )
                ),
            )
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-crash",
                )
                self.request(
                    root,
                    self.workspace_credential,
                    "page.snapshot",
                    request_id="snapshot-before-crash",
                )
                driver.crash_failures = 1
                crashed = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="crashing-observation",
                )
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-recovery",
                )
                invalidated = self.request(
                    root,
                    self.workspace_credential,
                    "page.click",
                    request_id="click-invalidated-ref",
                    arguments={"ref": "@e1"},
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-recovery",
                )
                observed = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="observation-after-recovery",
                )

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("running", status_result["browser_state"])
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("not_found", invalidated_error["code"])
        tab_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tab_items])
        self.assertEqual("succeeded", observed["status"])
        self.assertEqual([None], driver.start_calls)
        self.assertEqual([None], driver.recover_calls)

    def test_action_crash_after_visible_input_has_unknown_outcome_and_recovers(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingActionDriver()
            driver.page_snapshot = DriverPageSnapshot(
                url="about:blank",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", "Save", target=object(), interactive=True
                        ),
                    )
                ),
            )
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-action-crash",
                )
                self.request(
                    root,
                    self.workspace_credential,
                    "page.snapshot",
                    request_id="snapshot-before-action-crash",
                )
                crashed = self.request(
                    root,
                    self.workspace_credential,
                    "page.click",
                    request_id="crashing-action",
                    arguments={"ref": "@e1"},
                )
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-action-recovery",
                )
                invalidated = self.request(
                    root,
                    self.workspace_credential,
                    "page.click",
                    request_id="click-old-ref-after-action-recovery",
                    arguments={"ref": "@e1"},
                )

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("unknown_outcome", crash_error["code"])
        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("running", status_result["browser_state"])
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("not_found", invalidated_error["code"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(1, len(driver.action_calls))

    def test_failed_automatic_recovery_requires_an_explicit_start(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingObservationDriver()
            driver.recover_failures = 1
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-failed-recovery",
                )
                driver.crash_failures = 1
                crashed = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="crash-before-failed-recovery",
                )
                failed_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-failed-recovery",
                )
                before_restart = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="page-before-explicit-restart",
                )
                restarted = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="explicit-restart-after-failed-recovery",
                )
                after_restart = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="page-after-explicit-restart",
                )

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        status_result = cast("Mapping[str, object]", failed_status["result"])
        self.assertEqual("failed", status_result["browser_state"])
        stopped_error = cast("Mapping[str, object]", before_restart["error"])
        self.assertEqual("not_running", stopped_error["code"])
        self.assertEqual("succeeded", restarted["status"])
        self.assertEqual("succeeded", after_restart["status"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual([], driver.stop_calls)
        self.assertEqual([None, None], driver.start_calls)

    def test_automatic_recovery_runs_once_per_browser_start(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingObservationDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-first-lifetime",
                )
                driver.crash_failures = 2
                first_crash = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="first-crash",
                )
                second_crash = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="second-crash",
                )
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-first-lifetime",
                )
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-second-lifetime",
                )
                driver.crash_failures = 1
                third_crash = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_title",
                    request_id="third-crash",
                )

        for crashed in (first_crash, second_crash, third_crash):
            error = cast("Mapping[str, object]", crashed["error"])
            self.assertEqual("browser_crashed", error["code"])
        self.assertEqual([None, None], driver.start_calls)
        self.assertEqual([None, None], driver.recover_calls)

    def test_stop_clears_browser_state_and_restart_creates_a_fresh_tab(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.page_snapshot = DriverPageSnapshot(
                url="about:blank",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", "Save", target=object(), interactive=True
                        ),
                    )
                ),
            )
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-stop",
                )
                snapshot = self.request(
                    root,
                    self.workspace_credential,
                    "page.snapshot",
                    request_id="snapshot-before-stop",
                )
                stopped = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-browser",
                )
                while_stopped = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="list-while-stopped",
                )
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="restart-browser",
                )
                invalidated = self.request(
                    root,
                    self.workspace_credential,
                    "page.click",
                    request_id="click-stale-ref",
                    arguments={"ref": "@e1"},
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="list-after-restart",
                )

        snapshot_result = cast("Mapping[str, object]", snapshot["result"])
        self.assertIn("[ref=e1]", cast("str", snapshot_result["content"]))
        self.assertEqual("succeeded", stopped["status"])
        stopped_error = cast("Mapping[str, object]", while_stopped["error"])
        self.assertEqual("not_running", stopped_error["code"])
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("not_found", invalidated_error["code"])
        tabs_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tabs_result["tabs"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tab_items])
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual([None, None], driver.start_calls)
        self.assertEqual([], driver.action_calls)

    def test_stop_waits_for_an_in_flight_snapshot_before_clearing_state(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            target = object()
            driver.page_snapshot = DriverPageSnapshot(
                url="about:blank",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", "Save", target=target, interactive=True
                        ),
                    )
                ),
            )
            observations = ObservationEngine(driver)
            snapshot_gate = driver.block_snapshot()
            with RunningBroker(
                self.broker(root, driver, observations=observations),
                start_browser=False,
            ):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-snapshot-race",
                )
                with open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="snapshot-racing-stop",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot_request:
                    self.assertEqual(
                        {
                            "type": "accepted",
                            "request_id": "snapshot-racing-stop",
                        },
                        receive_message(snapshot_request),
                    )
                    self.assertTrue(snapshot_gate.entered.wait(2))
                    with open_command_request(
                        root / "broker.sock",
                        self.administrator_credential,
                        request_id="stop-during-snapshot",
                        operation="admin.browser.stop",
                        arguments={},
                    ) as stop_request:
                        self.assertEqual(
                            {
                                "type": "accepted",
                                "request_id": "stop-during-snapshot",
                            },
                            receive_message(stop_request),
                        )
                        stopped_status = self.request(
                            root,
                            self.administrator_credential,
                            "admin.status",
                            request_id="status-during-snapshot-stop",
                        )
                        self.assertEqual([], driver.stop_calls)
                        snapshot_gate.release()
                        snapshot_result = receive_message(snapshot_request)
                        stop_result = receive_message(stop_request)

                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="restart-after-snapshot-race",
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-snapshot-race",
                )

        status_result = cast("Mapping[str, object]", stopped_status["result"])
        self.assertEqual("stopped", status_result["browser_state"])
        self.assertEqual("failed", snapshot_result["status"])
        snapshot_error = cast("Mapping[str, object]", snapshot_result["error"])
        self.assertEqual("browser_state_changed", snapshot_error["code"])
        self.assertEqual("succeeded", stop_result["status"])
        self.assertEqual({}, observations.active_refs("workspace-1", "tab-1"))
        tab_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tab_items])

    def test_crash_recovery_waits_for_an_in_flight_observation(self) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingObservationDriver()
            driver.page_snapshot = DriverPageSnapshot(
                url="about:blank",
                document=DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "button", "Save", target=object(), interactive=True
                        ),
                    )
                ),
            )
            observations = ObservationEngine(driver)
            snapshot_gate = driver.block_snapshot()
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    observations=observations,
                    credentials=credentials,
                ),
                start_browser=False,
            ):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-race",
                )
                with (
                    open_command_request(
                        root / "broker.sock",
                        self.workspace_credential,
                        request_id="snapshot-racing-recovery",
                        operation="page.snapshot",
                        arguments={},
                    ) as snapshot_request,
                    open_command_request(
                        root / "broker.sock",
                        second_credential,
                        request_id="crash-during-snapshot",
                        operation="page.get_title",
                        arguments={},
                    ) as crash_request,
                ):
                    self.assertEqual(
                        {
                            "type": "accepted",
                            "request_id": "snapshot-racing-recovery",
                        },
                        receive_message(snapshot_request),
                    )
                    self.assertTrue(snapshot_gate.entered.wait(2))
                    driver.crash_failures = 1
                    self.assertEqual(
                        {
                            "type": "accepted",
                            "request_id": "crash-during-snapshot",
                        },
                        receive_message(crash_request),
                    )
                    self.assertTrue(driver.crashed.wait(2))
                    status = self.request(
                        root,
                        self.administrator_credential,
                        "admin.status",
                        request_id="status-during-crash-recovery",
                    )
                    self.assertEqual([], driver.recover_calls)
                    snapshot_gate.release()
                    snapshot_result = receive_message(snapshot_request)
                    crash_result = receive_message(crash_request)

                recovered_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-snapshot-recovery",
                )

        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("recovering", status_result["browser_state"])
        self.assertEqual("failed", snapshot_result["status"])
        snapshot_error = cast("Mapping[str, object]", snapshot_result["error"])
        self.assertEqual("browser_state_changed", snapshot_error["code"])
        crash_error = cast("Mapping[str, object]", crash_result["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        self.assertEqual({}, observations.active_refs("workspace-1", "tab-1"))
        tab_result = cast("Mapping[str, object]", recovered_tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-3"], [tab["tab_id"] for tab in tab_items])

    def test_failed_workspace_seeding_closes_the_context_before_retry(self) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.create_tab_failure_on_call = 2
            with RunningBroker(
                self.broker(root, driver, credentials=credentials),
                start_browser=False,
            ):
                failed_start = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-with-seeding-failure",
                )
                failed_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-seeding-failure",
                )
                retried = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="retry-after-seeding-failure",
                )
                first_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="first-tabs-after-seeding-retry",
                )
                second_tabs = self.request(
                    root,
                    second_credential,
                    "tab.list",
                    request_id="second-tabs-after-seeding-retry",
                )

        self.assertEqual("failed", failed_start["status"])
        status_result = cast("Mapping[str, object]", failed_status["result"])
        self.assertEqual("failed", status_result["browser_state"])
        self.assertEqual([None], driver.stop_calls)
        self.assertEqual("succeeded", retried["status"])
        first_result = cast("Mapping[str, object]", first_tabs["result"])
        first_items = cast("list[Mapping[str, object]]", first_result["tabs"])
        second_result = cast("Mapping[str, object]", second_tabs["result"])
        second_items = cast("list[Mapping[str, object]]", second_result["tabs"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in first_items])
        self.assertEqual(["tab-3"], [tab["tab_id"] for tab in second_items])

    def test_failed_recovery_seeding_closes_context_before_retry(self) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(
                self.broker(root, driver, credentials=credentials),
                start_browser=False,
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-seeding-failure",
                )
                driver.create_tab_failure_on_call = 4
                failed_recovery = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                with self.assertRaisesRegex(RuntimeError, "tab creation failed"):
                    failed_recovery.result(2)
                failed_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-recovery-seeding-failure",
                )
                self.assertEqual([None], driver.stop_calls)
                retried = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="retry-after-recovery-seeding-failure",
                )
                first_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="first-tabs-after-recovery-seeding-retry",
                )
                second_tabs = self.request(
                    root,
                    second_credential,
                    "tab.list",
                    request_id="second-tabs-after-recovery-seeding-retry",
                )

        status_result = cast("Mapping[str, object]", failed_status["result"])
        self.assertEqual("failed", status_result["browser_state"])
        self.assertEqual("succeeded", retried["status"])
        first_result = cast("Mapping[str, object]", first_tabs["result"])
        first_items = cast("list[Mapping[str, object]]", first_result["tabs"])
        second_result = cast("Mapping[str, object]", second_tabs["result"])
        second_items = cast("list[Mapping[str, object]]", second_result["tabs"])
        self.assertEqual(["tab-4"], [tab["tab_id"] for tab in first_items])
        self.assertEqual(["tab-5"], [tab["tab_id"] for tab in second_items])

    def test_rejected_transitions_and_failed_start_retry_are_explicit(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                stop_while_stopped = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-while-stopped",
                )
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-once",
                )
                repeated_start = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-twice",
                )
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-once",
                )
                repeated_stop = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-twice",
                )
                driver.start_failures = 1
                failed_start = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-fails",
                )
                failed_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-failed",
                )
                stop_while_failed = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-while-failed",
                )
                retried = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-after-failure",
                )
                driver.stop_failures = 1
                failed_stop = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-fails",
                )
                failed_stop_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-stop-failed",
                )

        stopped_error = cast("Mapping[str, object]", stop_while_stopped["error"])
        self.assertEqual("not_running", stopped_error["code"])
        repeated_start_error = cast("Mapping[str, object]", repeated_start["error"])
        self.assertEqual("browser_state_changed", repeated_start_error["code"])
        repeated_stop_error = cast("Mapping[str, object]", repeated_stop["error"])
        self.assertEqual("not_running", repeated_stop_error["code"])
        self.assertEqual("failed", failed_start["status"])
        failed_status_result = cast("Mapping[str, object]", failed_status["result"])
        self.assertEqual("failed", failed_status_result["browser_state"])
        failed_stop_error = cast("Mapping[str, object]", stop_while_failed["error"])
        self.assertEqual("browser_state_changed", failed_stop_error["code"])
        self.assertEqual("succeeded", retried["status"])
        self.assertEqual("failed", failed_stop["status"])
        failed_stop_status_result = cast(
            "Mapping[str, object]", failed_stop_status["result"]
        )
        self.assertEqual("failed", failed_stop_status_result["browser_state"])
        self.assertEqual([None, None, None], driver.start_calls)
        self.assertEqual([None, None], driver.stop_calls)

    def test_starting_is_observable_and_conflicting_transitions_do_not_overlap(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            start_gate = driver.block_start()
            with RunningBroker(  # noqa: SIM117
                self.broker(root, driver), start_browser=False
            ):
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="blocked-start",
                    operation="admin.browser.start",
                    arguments={},
                ) as blocked_start:
                    self.assertEqual(
                        {"type": "accepted", "request_id": "blocked-start"},
                        receive_message(blocked_start),
                    )
                    self.assertTrue(start_gate.entered.wait(2))
                    status = self.request(
                        root,
                        self.administrator_credential,
                        "admin.status",
                        request_id="status-starting",
                    )
                    conflicting_start = self.request(
                        root,
                        self.administrator_credential,
                        "admin.browser.start",
                        request_id="conflicting-start",
                    )
                    conflicting_stop = self.request(
                        root,
                        self.administrator_credential,
                        "admin.browser.stop",
                        request_id="conflicting-stop",
                    )
                    start_gate.release()
                    started = receive_message(blocked_start)

        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("starting", status_result["browser_state"])
        for result in (conflicting_start, conflicting_stop):
            error = cast("Mapping[str, object]", result["error"])
            self.assertEqual("browser_state_changed", error["code"])
        self.assertEqual("succeeded", started["status"])
        self.assertEqual([None], driver.start_calls)
        self.assertEqual([], driver.stop_calls)

    def test_stop_in_progress_rejects_other_lifecycle_requests(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            stop_gate = driver.block_stop()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-blocked-stop",
                )
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="blocked-stop",
                    operation="admin.browser.stop",
                    arguments={},
                ) as blocked_stop:
                    self.assertEqual(
                        {"type": "accepted", "request_id": "blocked-stop"},
                        receive_message(blocked_stop),
                    )
                    self.assertTrue(stop_gate.entered.wait(2))
                    status = self.request(
                        root,
                        self.administrator_credential,
                        "admin.status",
                        request_id="status-during-stop",
                    )
                    conflicting_start = self.request(
                        root,
                        self.administrator_credential,
                        "admin.browser.start",
                        request_id="start-during-stop",
                    )
                    conflicting_stop = self.request(
                        root,
                        self.administrator_credential,
                        "admin.browser.stop",
                        request_id="stop-during-stop",
                    )
                    stop_gate.release()
                    stopped = receive_message(blocked_stop)

        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("stopped", status_result["browser_state"])
        for result in (conflicting_start, conflicting_stop):
            conflict_error = cast("Mapping[str, object]", result["error"])
            self.assertEqual("browser_state_changed", conflict_error["code"])
        self.assertEqual("succeeded", stopped["status"])
        self.assertEqual([None], driver.stop_calls)

    def test_internal_recovery_is_serialized_observable_and_can_fail(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            recovery_gate = driver.block_recovery()
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery",
                )
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                self.assertTrue(recovery_gate.entered.wait(2))
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-recovering",
                )
                conflicting_stop = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-during-recovery",
                )
                conflicting_start = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-during-recovery",
                )
                recovery_gate.release()
                recovering.result(2)
                recovered_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-recovered",
                )
                recovered_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-recovery",
                )

                driver.recover_gate = None
                driver.recover_failures = 1
                failed_recovery = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                with self.assertRaisesRegex(RuntimeError, "recovery failed"):
                    failed_recovery.result(2)
                failed_status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-recovery-failed",
                )

        status_result = cast("Mapping[str, object]", status["result"])
        self.assertEqual("recovering", status_result["browser_state"])
        for result in (conflicting_stop, conflicting_start):
            conflict_error = cast("Mapping[str, object]", result["error"])
            self.assertEqual("browser_state_changed", conflict_error["code"])
        recovered_result = cast("Mapping[str, object]", recovered_status["result"])
        self.assertEqual("running", recovered_result["browser_state"])
        recovered_tab_result = cast("Mapping[str, object]", recovered_tabs["result"])
        recovered_tab_items = cast(
            "list[Mapping[str, object]]", recovered_tab_result["tabs"]
        )
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in recovered_tab_items])
        failed_result = cast("Mapping[str, object]", failed_status["result"])
        self.assertEqual("failed", failed_result["browser_state"])
        self.assertEqual([None, None], driver.recover_calls)
        self.assertEqual([], driver.stop_calls)

    def test_external_page_close_during_starting_replaces_the_closed_tab(self) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseSeededTabDuringStartingDriver()
            with RunningBroker(
                self.broker(root, driver, credentials=credentials),
                start_browser=False,
            ):
                started = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-with-external-close",
                )
                first_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="first-tabs-after-start-close",
                )
                second_tabs = self.request(
                    root,
                    second_credential,
                    "tab.list",
                    request_id="second-tabs-after-start-close",
                )

        self.assertEqual("succeeded", started["status"])
        self.assertEqual(
            ["tab-3"], [tab["tab_id"] for tab in first_tabs["result"]["tabs"]]
        )
        self.assertEqual(
            ["tab-2"], [tab["tab_id"] for tab in second_tabs["result"]["tabs"]]
        )
        self.assertEqual({"tab-2", "tab-3"}, set(driver.tabs))

    def test_timed_out_owned_creation_preserves_timeout_behavior(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-timed-out-owned-creation",
                )
                creation_gate = driver.block_create_tab()
                with open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="timed-out-owned-creation",
                    operation="tab.new",
                    arguments={"timeout_ms": 1},
                ) as creation:
                    self.assertEqual("accepted", receive_message(creation)["type"])
                    self.assertTrue(creation_gate.entered.wait(2))
                    timed_out = receive_message(creation)

                async def request_tasks_done() -> bool:
                    return all(
                        task.done() for task in running.broker._requests.values()
                    )

                self.assertTrue(
                    asyncio.run_coroutine_threadsafe(
                        request_tasks_done(), running.loop
                    ).result(2)
                )

        self.assertEqual("failed", timed_out["status"])
        self.assertEqual("unknown_outcome", timed_out["error"]["code"])
        self.assertEqual({"tab-1"}, set(driver.tabs))

    def test_timed_out_workspace_disposition_reconciles_after_physical_close(
        self,
    ) -> None:
        driver = _GatedDispositionDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-workspace-close-timeout",
                )
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="timed-out-workspace-close",
                    operation="admin.workspace.close",
                    arguments={
                        "workspace_id": "workspace-1",
                        "tabs": "close",
                        "timeout_ms": 1,
                    },
                ) as close_request:
                    self.assertEqual("accepted", receive_message(close_request)["type"])
                    self.assertTrue(driver.disposition_gate.entered.wait(2))
                    time.sleep(0.05)
                    driver.disposition_gate.release()
                    closed = receive_message(close_request)
                tab_list = self.request(
                    root,
                    self.administrator_credential,
                    "admin.tab.list",
                    request_id="tabs-after-timed-out-workspace-close",
                )
                workspace_list = self.request(
                    root,
                    self.administrator_credential,
                    "admin.workspace.list",
                    request_id="workspaces-after-timed-out-workspace-close",
                )
                self.assertEqual("succeeded", workspace_list["status"])

        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", closed["error"]["code"])
        self.assertEqual([], tab_list["result"]["tabs"])
        self.assertEqual(
            ["workspace-1"],
            [item["workspace_id"] for item in workspace_list["result"]["workspaces"]],
        )
        self.assertEqual({}, driver.tabs)

    def test_timed_out_stop_does_not_cancel_external_replacement(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-timed-out-stop",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="timed-out-stop",
                    operation="admin.browser.stop",
                    arguments={"timeout_ms": 1},
                ) as stop_request:
                    self.assertEqual("accepted", receive_message(stop_request)["type"])
                    time.sleep(0.05)
                    self.assertEqual([], driver.stop_calls)
                    replacement_gate.release()
                    stopped = receive_message(stop_request)
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-timed-out-stop",
                )

        self.assertEqual("failed", stopped["status"])
        self.assertEqual("unknown_outcome", stopped["error"]["code"])
        self.assertEqual("failed", status["result"]["browser_state"])
        self.assertEqual([], driver.stop_calls)
        self.assertEqual({"tab-2"}, set(driver.tabs))

    def test_cancelled_broker_close_drains_external_replacement_without_stopping_browser(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running = RunningBroker(self.broker(root, driver), start_browser=False)
            running.__enter__()
            try:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-cancelled-broker-close",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                closing = asyncio.run_coroutine_threadsafe(
                    running.broker.close(), running.loop
                )

                async def wait_for_close_drain() -> None:
                    while running.broker._server is not None:
                        await asyncio.sleep(0)

                asyncio.run_coroutine_threadsafe(
                    wait_for_close_drain(), running.loop
                ).result(2)
                self.assertTrue(closing.cancel())
                replacement_gate.release()
                with self.assertRaises(CancelledError):
                    closing.result(2)

                async def wait_for_close_cleanup() -> None:
                    while (
                        running.broker._server is not None
                        or running.broker._journal is not None
                        or running.broker._page_close_tasks
                    ):
                        await asyncio.sleep(0)
                    await asyncio.sleep(0)

                asyncio.run_coroutine_threadsafe(
                    wait_for_close_cleanup(), running.loop
                ).result(2)
            finally:
                running.loop.call_soon_threadsafe(running.loop.stop)
                running.thread.join(5)
                running.loop.close()

        self.assertEqual({"tab-2"}, set(driver.tabs))
        self.assertEqual([], driver.stop_calls)

    def test_recovery_surfaces_close_failure_without_leaving_recovered_context_failed(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-close-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                with self.assertRaisesRegex(RuntimeError, "fake tab creation failed"):
                    recovering.result(2)
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-recovery-close-failure",
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-recovery-close-failure",
                )

        self.assertEqual("running", status["result"]["browser_state"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-2"}, set(driver.tabs))

    def test_requested_close_timeout_reconciles_after_physical_close(self) -> None:
        driver = _GatedCloseDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-requested-close-timeout",
                )
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="requested-close-timeout",
                    operation="admin.tab.close",
                    arguments={"tab_id": "tab-1", "timeout_ms": 1},
                ) as close_request:
                    self.assertEqual("accepted", receive_message(close_request)["type"])
                    self.assertTrue(driver.close_called.wait(2))
                    self.assertTrue(driver.close_gate.entered.wait(2))
                    time.sleep(0.05)
                    driver.close_gate.release()
                    closed = receive_message(close_request)
                tabs = self.request(
                    root,
                    self.administrator_credential,
                    "admin.tab.list",
                    request_id="tabs-after-requested-close-timeout",
                )

        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", closed["error"]["code"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-2"}, set(driver.tabs))

    def test_external_page_close_during_recovery_replaces_the_closed_tab(self) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseSeededTabDuringRecoveryDriver()
            with RunningBroker(
                self.broker(root, driver, credentials=credentials),
                start_browser=False,
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-close",
                )
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                recovering.result(2)
                first_tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="first-tabs-after-recovery-close",
                )
                second_tabs = self.request(
                    root,
                    second_credential,
                    "tab.list",
                    request_id="second-tabs-after-recovery-close",
                )

        self.assertEqual(
            ["tab-5"], [tab["tab_id"] for tab in first_tabs["result"]["tabs"]]
        )
        self.assertEqual(
            ["tab-4"], [tab["tab_id"] for tab in second_tabs["result"]["tabs"]]
        )
        self.assertEqual({"tab-4", "tab-5"}, set(driver.tabs))

    def test_broker_requested_close_does_not_duplicate_ref_invalidation(self) -> None:
        driver = _CloseEventDriver()
        observations = ObservationEngine(driver)
        driver.page_snapshot = DriverPageSnapshot(
            "about:blank",
            DriverSnapshotDocument(
                (DriverAccessibilityNode("button", "Save", target=object()),)
            ),
        )

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, observations=observations),
                start_browser=False,
            ):
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-requested-close",
                )
                self.request(
                    root,
                    self.workspace_credential,
                    "page.snapshot",
                    request_id="snapshot-before-requested-close",
                )
                closed = self.request(
                    root,
                    self.administrator_credential,
                    "admin.tab.close",
                    request_id="requested-close",
                    arguments={"tab_id": "tab-1"},
                )

        self.assertEqual("succeeded", closed["status"])
        self.assertEqual(1, observations.generation("workspace-1", "tab-1"))

    def test_external_page_close_and_resolve_create_one_replacement(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-resolve-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                with open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="resolve-during-external-close",
                    operation="page.get_url",
                    arguments={},
                ) as connection:
                    self.assertEqual("accepted", receive_message(connection)["type"])
                    replacement_gate.release()
                    result = receive_message(connection)

        self.assertEqual("succeeded", result["status"])
        self.assertEqual("about:blank", result["result"]["url"])
        self.assertEqual(2, driver.create_tab_calls)

    def test_admin_tab_list_waits_for_external_last_tab_replacement(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-list-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="list-during-external-replacement",
                    operation="admin.tab.list",
                    arguments={},
                ) as listing:
                    self.assertEqual("accepted", receive_message(listing)["type"])
                    listing.settimeout(0.05)
                    with self.assertRaises(TimeoutError):
                        receive_message(listing)
                    listing.settimeout(2)
                    replacement_gate.release()
                    listed = receive_message(listing)

        self.assertEqual("succeeded", listed["status"])
        self.assertEqual(["tab-2"], [tab["tab_id"] for tab in listed["result"]["tabs"]])
        self.assertEqual({"tab-2"}, set(driver.tabs))

    def test_stop_waits_for_external_replacement_before_resetting_tabs(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-stop-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="stop-during-external-replacement",
                    operation="admin.browser.stop",
                    arguments={},
                ) as stop_request:
                    self.assertEqual("accepted", receive_message(stop_request)["type"])
                    self.assertEqual([], driver.stop_calls)
                    replacement_gate.release()
                    stopped = receive_message(stop_request)
                driver.create_tab_gate = None
                started = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="restart-after-stop-close-race",
                )
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-stop-close-race",
                )

        self.assertEqual("succeeded", stopped["status"])
        self.assertEqual("succeeded", started["status"])
        self.assertEqual(["tab-3"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-3"}, set(driver.tabs))

    def test_recovery_waits_for_external_replacement_before_resetting_tabs(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-recovery-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                self.assertTrue(replacement_gate.entered.wait(2))
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                self.assertEqual([], driver.recover_calls)
                replacement_gate.release()
                driver.create_tab_gate = None
                recovering.result(2)
                tabs = self.request(
                    root,
                    self.workspace_credential,
                    "tab.list",
                    request_id="tabs-after-recovery-close-race",
                )

        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(["tab-3"], [tab["tab_id"] for tab in tabs["result"]["tabs"]])
        self.assertEqual({"tab-3"}, set(driver.tabs))

    def test_stop_surfaces_external_replacement_failure(self) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-stop-replacement-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                stopped = self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.stop",
                    request_id="stop-replacement-failure",
                )
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-stop-replacement-failure",
                )

        self.assertEqual("failed", stopped["status"])
        self.assertEqual("unknown_outcome", stopped["error"]["code"])
        self.assertEqual("failed", status["result"]["browser_state"])
        self.assertEqual([None], driver.stop_calls)

    def test_external_replacement_failure_is_scoped_to_the_owning_workspace(
        self,
    ) -> None:
        second_credential = "browser-lifecycle-second-workspace"
        credentials = (
            WorkspaceCredential.create(
                principal="workspace-principal",
                workspace_id="workspace-1",
                credential=self.workspace_credential,
            ),
            WorkspaceCredential.create(
                principal="second-workspace-principal",
                workspace_id="workspace-2",
                credential=second_credential,
            ),
        )
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 3
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, credentials=credentials),
                start_browser=False,
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-scoped-replacement-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                failed = self.request(
                    root,
                    second_credential,
                    "page.get_url",
                    request_id="page-get-url-other-workspace",
                    arguments={"tab_id": "tab-1"},
                )
                self.assertEqual([], driver.recover_calls)
                owner_failure = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="page-get-url-owning-workspace",
                    arguments={"tab_id": "tab-1"},
                )

        self.assertEqual("failed", failed["status"])
        self.assertEqual("not_found", failed["error"]["code"])
        self.assertEqual("browser_crashed", owner_failure["error"]["code"])

    def test_admin_tab_list_surfaces_external_replacement_failure_and_recovers(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-replacement-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                failed = self.request(
                    root,
                    self.administrator_credential,
                    "admin.tab.list",
                    request_id="replacement-failure",
                )
                status = self.request(
                    root,
                    self.administrator_credential,
                    "admin.status",
                    request_id="status-after-replacement-failure",
                )

        self.assertEqual("failed", failed["status"])
        self.assertEqual("browser_crashed", failed["error"]["code"])
        self.assertEqual("running", status["result"]["browser_state"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(3, driver.create_tab_calls)

    def test_external_page_close_invalidates_in_flight_observation_and_replaces_tab(
        self,
    ) -> None:
        driver = FakeDriver()
        target = object()
        driver.page_snapshot = DriverPageSnapshot(
            "about:blank",
            DriverSnapshotDocument(
                (DriverAccessibilityNode("button", "Save", target=target),)
            ),
        )
        observations = ObservationEngine(driver)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, observations=observations),
                start_browser=False,
            ) as running:
                self.request(
                    root,
                    self.administrator_credential,
                    "admin.browser.start",
                    request_id="start-before-external-close",
                )
                initial = self.request(
                    root,
                    self.workspace_credential,
                    "page.snapshot",
                    request_id="snapshot-before-external-close",
                )
                capture_gate = driver.block_capture()
                with open_command_request(
                    root / "broker.sock",
                    self.workspace_credential,
                    request_id="snapshot-racing-external-close",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot_request:
                    self.assertEqual(
                        {
                            "type": "accepted",
                            "request_id": "snapshot-racing-external-close",
                        },
                        receive_message(snapshot_request),
                    )
                    self.assertTrue(capture_gate.entered.wait(2))
                    asyncio.run_coroutine_threadsafe(
                        driver.emit_page_closed("tab-1"), running.loop
                    ).result(2)
                    capture_gate.release()
                    racing = receive_message(snapshot_request)
                replacement = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="get-replacement-after-external-close",
                )

        self.assertEqual("succeeded", initial["status"])
        self.assertEqual("failed", racing["status"])
        self.assertEqual(
            "browser_state_changed",
            cast("Mapping[str, object]", racing["error"])["code"],
        )
        self.assertEqual({}, observations.active_refs("workspace-1", "tab-1"))
        self.assertEqual("succeeded", replacement["status"])
        self.assertEqual("about:blank", replacement["result"]["url"])
        self.assertEqual(2, driver.create_tab_calls)

    def test_non_browser_operations_remain_available_while_stopped(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                browser_request = self.request(
                    root,
                    self.workspace_credential,
                    "page.get_url",
                    request_id="stopped-browser-request",
                )
                request_status = self.request(
                    root,
                    self.workspace_credential,
                    "request.status",
                    request_id="lookup-stopped-request",
                    arguments={"request_id": "stopped-browser-request"},
                )
                workspaces = self.request(
                    root,
                    self.administrator_credential,
                    "admin.workspace.list",
                    request_id="list-workspaces-while-stopped",
                )
                workspace_start = self.request(
                    root,
                    self.workspace_credential,
                    "admin.browser.start",
                    request_id="workspace-start-browser",
                )

        self.assertEqual("failed", browser_request["status"])
        status_result = cast("Mapping[str, object]", request_status["result"])
        self.assertEqual(
            {
                "request_id": "stopped-browser-request",
                "status": "failed",
            },
            status_result,
        )
        workspace_result = cast("Mapping[str, object]", workspaces["result"])
        listed = cast("list[Mapping[str, object]]", workspace_result["workspaces"])
        self.assertEqual(["workspace-1"], [item["workspace_id"] for item in listed])
        start_error = cast("Mapping[str, object]", workspace_start["error"])
        self.assertEqual("unsupported_operation", start_error["code"])
        self.assertEqual([], driver.start_calls)


if __name__ == "__main__":
    unittest.main()
