from __future__ import annotations

import asyncio
import socket
import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from concurrent.futures import Future
from pathlib import Path
from typing import Any, cast

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverPoint,
    DriverSnapshotDocument,
    DriverTab,
    VisibleInputMarker,
)
from betake.observation import ObservationEngine
from betake.protocol import ProtocolError
from betake.supervision import SupervisionPolicy
from tests.broker_test_support import (
    DEFAULT_WORKSPACE_ID,
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    error_of,
    open_command_request,
    receive_message,
    result_of,
)
from tests.hang_guard import HANG_GUARD_SECONDS


def open_as(socket_path: Path, who: str | None, **keywords: Any) -> socket.socket:
    return open_command_request(socket_path, session=who, **keywords)


def tab_ids(message: Mapping[str, object]) -> list[object]:
    tabs = cast("list[dict[str, object]]", result_of(message)["tabs"])
    return [tab["tab_id"] for tab in tabs]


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
            self.crash()
            raise RuntimeError("fake browser crashed")
        return self.title


class _CloseEventDriver(FakeDriver):
    async def close_tab(self, tab_id: str) -> None:
        await super().close_tab(tab_id)
        if self.page_closed_handler is not None:
            self.page_closed_handler(tab_id)


class _CloseSeededTabDuringStartingDriver(FakeDriver):
    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        tab = await super().create_tab(url, tab_id=tab_id, jar=jar)
        if self.create_tab_calls == 2:
            await self.emit_page_closed("tab-1")
        return tab


class _CloseCreatedTabDriver(FakeDriver):
    def __init__(self, close_on_calls: set[int]) -> None:
        super().__init__()
        self.close_on_calls = close_on_calls

    async def create_tab(
        self,
        url: str | None = None,
        *,
        tab_id: str | None = None,
        jar: str | None = None,
    ) -> DriverTab:
        tab = await super().create_tab(url, tab_id=tab_id, jar=jar)
        if self.create_tab_calls in self.close_on_calls:
            await self.emit_page_closed(tab.tab_id)
        return tab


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
        point: DriverPoint | None = None,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        self.crash()
        raise RuntimeError("fake browser crashed after visible input")


class BrowserLifecycleContractTests(unittest.TestCase):
    default_session = None
    second_session = "second"

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        observations: ObservationEngine | None = None,
        supervision: SupervisionPolicy | None = None,
    ) -> Broker:
        self.built = Broker(
            root / "broker.sock",
            driver=driver,
            observations=observations,
            supervision=supervision,
        )
        return self.built

    def browser_state(self) -> str:
        return self.built._browser_state.value

    def start_task(self) -> Future[None]:
        running = RunningBroker.of(self.built)
        return asyncio.run_coroutine_threadsafe(
            running.broker._start_browser(None), running.loop
        )

    def stop_task(self) -> Future[None]:
        running = RunningBroker.of(self.built)
        return asyncio.run_coroutine_threadsafe(
            running.broker._stop_browser(None), running.loop
        )

    def settled(self, task: Future[None]) -> BaseException | None:
        try:
            task.result(HANG_GUARD_SECONDS)
        except Exception as error:  # noqa: BLE001
            return error
        return None

    def code_of(self, failure: BaseException | None) -> str:
        assert isinstance(failure, ProtocolError), failure
        return failure.code

    def stop(self) -> BaseException | None:
        return self.settled(self.stop_task())

    def wait_for_state(self, *states: str) -> str:
        deadline = time.monotonic() + HANG_GUARD_SECONDS
        while self.browser_state() not in states:
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.005)
        return self.browser_state()

    def start(
        self,
        root: Path,
        *,
        request_id: str,
        sessions: tuple[str | None, ...] = (None,),
    ) -> BaseException | None:
        failure = self.settled(self.start_task())
        if failure is None:
            for session in sessions:
                self.request(
                    root,
                    session,
                    "tab.list",
                    request_id=f"{request_id}-seed-{session or 'default'}",
                )
        return failure

    def request(
        self,
        root: Path,
        session: str | None,
        operation: str,
        *,
        request_id: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        with open_as(
            root / "broker.sock",
            session,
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
                state = self.browser_state()

        self.assertEqual("stopped", state)
        self.assertEqual([], driver.start_calls)

    def test_workspace_browser_request_after_a_stop_starts_the_browser_again(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver("https://example.test/")
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.start(root, request_id="start-before-stop")
                stopped = self.stop()
                state = self.browser_state()
                result = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="get-after-stop",
                )

        self.assertIsNone(stopped)
        self.assertEqual("stopped", state)
        self.assertEqual("succeeded", result["status"])
        self.assertEqual([None, None], driver.start_calls)
        self.assertEqual(1, len(driver.get_url_calls))

    def test_start_retries_a_tab_closed_before_ownership_assignment(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseCreatedTabDriver({1})
            with RunningBroker(self.broker(root, driver), start_browser=False):
                failure = self.start(
                    root,
                    request_id="start-retries-closed-created-tab",
                )
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-start-retry",
                )
                open_tabs = set(driver.tabs)

        self.assertIsNone(failure)
        self.assertEqual(["tab-2"], tab_ids(tabs))
        self.assertEqual({"tab-2"}, open_tabs)

    def test_start_launches_and_seeds_each_workspace(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                started = self.start(
                    root,
                    request_id="start-browser",
                )
                status = self.browser_state()
                page = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="get-after-start",
                )

        self.assertIsNone(started)
        self.assertEqual("running", status)
        self.assertEqual({"url": "about:blank"}, page["result"])
        self.assertEqual([None], driver.start_calls)
        self.assertEqual(2, driver.next_tab)

    def test_observation_crash_recovers_with_remembered_tabs_and_stale_refs(
        self,
    ) -> None:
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
                self.start(
                    root,
                    request_id="start-before-crash",
                )
                self.request(
                    root,
                    self.default_session,
                    "page.snapshot",
                    request_id="snapshot-before-crash",
                )
                driver.crash_failures = 1
                crashed = self.request(
                    root,
                    self.default_session,
                    "page.get_title",
                    request_id="crashing-observation",
                )
                status = self.browser_state()
                invalidated = self.request(
                    root,
                    self.default_session,
                    "page.click",
                    request_id="click-invalidated-ref",
                    arguments={"ref": "@e1"},
                )
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-recovery",
                )
                observed = self.request(
                    root,
                    self.default_session,
                    "page.get_title",
                    request_id="observation-after-recovery",
                )

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        self.assertEqual("running", status)
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("stale_ref", invalidated_error["code"])
        tab_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in tab_items])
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
                self.start(
                    root,
                    request_id="start-before-action-crash",
                )
                self.request(
                    root,
                    self.default_session,
                    "page.snapshot",
                    request_id="snapshot-before-action-crash",
                )
                crashed = self.request(
                    root,
                    self.default_session,
                    "page.click",
                    request_id="crashing-action",
                    arguments={"ref": "@e1"},
                )
                status = self.browser_state()
                invalidated = self.request(
                    root,
                    self.default_session,
                    "page.click",
                    request_id="click-old-ref-after-action-recovery",
                    arguments={"ref": "@e1"},
                )

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("unknown_outcome", crash_error["code"])
        self.assertEqual("running", status)
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("stale_ref", invalidated_error["code"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(1, len(driver.action_calls))

    def test_failed_automatic_recovery_fails_fast_until_the_browser_starts_again(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CrashingObservationDriver()
            driver.recover_failures = 1
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY),
                start_browser=False,
            ):
                self.start(
                    root,
                    request_id="start-before-failed-recovery",
                )
                driver.crash_failures = 1
                crashed = self.request(
                    root,
                    self.default_session,
                    "page.get_title",
                    request_id="crash-before-failed-recovery",
                )
                failed_status = self.browser_state()
                before_restart = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="page-before-restart",
                )
                restarted = self.start(
                    root,
                    request_id="restart-after-failed-recovery",
                )
                after_restart = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="page-after-restart",
                )
                stop_calls_at_close = list(driver.stop_calls)

        crash_error = cast("Mapping[str, object]", crashed["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        self.assertEqual("failed", failed_status)
        unavailable = cast("Mapping[str, object]", before_restart["error"])
        self.assertEqual("browser_unavailable", unavailable["code"])
        self.assertIn("retry in about", cast("str", unavailable["detail"]))
        self.assertIsNone(restarted)
        self.assertEqual("succeeded", after_restart["status"])
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual([], stop_calls_at_close)
        self.assertEqual([None, None], driver.start_calls)

    def test_stop_clears_browser_state_and_restart_reopens_the_remembered_tab(
        self,
    ) -> None:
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
                self.start(
                    root,
                    request_id="start-before-stop",
                )
                snapshot = self.request(
                    root,
                    self.default_session,
                    "page.snapshot",
                    request_id="snapshot-before-stop",
                )
                stopped = self.stop()
                state_after_stop = self.browser_state()
                restarted = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="list-after-stop",
                )
                invalidated = self.request(
                    root,
                    self.default_session,
                    "page.click",
                    request_id="click-stale-ref",
                    arguments={"ref": "@e1"},
                )
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="list-after-restart",
                )
                stop_calls_at_close = list(driver.stop_calls)

        snapshot_result = cast("Mapping[str, object]", snapshot["result"])
        self.assertIn("[ref=e1]", cast("str", snapshot_result["content"]))
        self.assertIsNone(stopped)
        self.assertEqual("stopped", state_after_stop)
        self.assertEqual("succeeded", restarted["status"])
        invalidated_error = cast("Mapping[str, object]", invalidated["error"])
        self.assertEqual("stale_ref", invalidated_error["code"])
        tabs_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tabs_result["tabs"])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in tab_items])
        self.assertEqual([None], stop_calls_at_close)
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
                self.start(
                    root,
                    request_id="start-before-snapshot-race",
                )
                with open_as(
                    root / "broker.sock",
                    self.default_session,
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
                    self.assertTrue(snapshot_gate.entered.wait(HANG_GUARD_SECONDS))
                    stopping = self.stop_task()
                    self.wait_for_state("stopped")
                    self.assertEqual([], driver.stop_calls)
                    snapshot_gate.release()
                    snapshot_result = receive_message(snapshot_request)
                    stop_failure = self.settled(stopping)

                self.start(
                    root,
                    request_id="restart-after-snapshot-race",
                )
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-snapshot-race",
                )

        self.assertEqual("failed", snapshot_result["status"])
        snapshot_error = cast("Mapping[str, object]", snapshot_result["error"])
        self.assertEqual("browser_state_changed", snapshot_error["code"])
        self.assertIsNone(stop_failure)
        self.assertEqual({}, observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1"))
        tab_result = cast("Mapping[str, object]", tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in tab_items])

    def test_crash_recovery_waits_for_an_in_flight_observation(self) -> None:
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
                ),
                start_browser=False,
            ):
                self.start(
                    root,
                    request_id="start-before-recovery-race",
                    sessions=(self.default_session, self.second_session),
                )
                with open_as(
                    root / "broker.sock",
                    self.default_session,
                    request_id="snapshot-racing-recovery",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot_request:
                    self.assertEqual(
                        {
                            "type": "accepted",
                            "request_id": "snapshot-racing-recovery",
                        },
                        receive_message(snapshot_request),
                    )
                    self.assertTrue(snapshot_gate.entered.wait(HANG_GUARD_SECONDS))
                    driver.crash_failures = 1
                    with open_as(
                        root / "broker.sock",
                        self.second_session,
                        request_id="crash-during-snapshot",
                        operation="page.get_title",
                        arguments={},
                    ) as crash_request:
                        self.assertEqual(
                            {
                                "type": "accepted",
                                "request_id": "crash-during-snapshot",
                            },
                            receive_message(crash_request),
                        )
                        self.assertTrue(driver.crashed.wait(HANG_GUARD_SECONDS))
                        status = self.wait_for_state("failed", "recovering")
                        self.assertEqual([], driver.recover_calls)
                        snapshot_gate.release()
                        snapshot_result = receive_message(snapshot_request)
                        crash_result = receive_message(crash_request)

                recovered_tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-snapshot-recovery",
                )

        self.assertIn(status, {"failed", "recovering"})
        self.assertEqual("failed", snapshot_result["status"])
        snapshot_error = cast("Mapping[str, object]", snapshot_result["error"])
        self.assertEqual("browser_state_changed", snapshot_error["code"])
        crash_error = cast("Mapping[str, object]", crash_result["error"])
        self.assertEqual("browser_crashed", crash_error["code"])
        self.assertEqual({}, observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1"))
        tab_result = cast("Mapping[str, object]", recovered_tabs["result"])
        tab_items = cast("list[Mapping[str, object]]", tab_result["tabs"])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in tab_items])

    def test_rejected_transitions_and_failed_start_retry_are_explicit(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY),
                start_browser=False,
            ):
                stop_while_stopped = self.stop()
                self.start(
                    root,
                    request_id="start-once",
                )
                repeated_start = self.start(
                    root,
                    request_id="start-twice",
                )
                self.stop()
                repeated_stop = self.stop()
                driver.start_failures = 1
                failed_start = self.start(
                    root,
                    request_id="start-fails",
                )
                failed_state = self.browser_state()
                stop_while_failed = self.stop()
                retried = self.start(
                    root,
                    request_id="start-after-failure",
                )
                driver.stop_failures = 1
                failed_stop = self.stop()
                failed_stop_state = self.browser_state()
                stop_calls_at_close = list(driver.stop_calls)

        self.assertEqual("not_running", self.code_of(stop_while_stopped))
        self.assertEqual("browser_state_changed", self.code_of(repeated_start))
        self.assertEqual("not_running", self.code_of(repeated_stop))
        self.assertIsNotNone(failed_start)
        self.assertEqual("failed", failed_state)
        self.assertIsNone(stop_while_failed)
        self.assertIsNone(retried)
        self.assertIsNotNone(failed_stop)
        self.assertEqual("failed", failed_stop_state)
        self.assertEqual([None, None, None], driver.start_calls)
        self.assertEqual([None, None, None], stop_calls_at_close)

    def test_starting_is_observable_and_conflicting_transitions_do_not_overlap(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            start_gate = driver.block_start()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                blocked_start = self.start_task()
                self.assertTrue(start_gate.entered.wait(HANG_GUARD_SECONDS))
                state = self.browser_state()
                conflicting_start = self.start(
                    root,
                    request_id="conflicting-start",
                )
                conflicting_stop = self.stop()
                start_gate.release()
                started = self.settled(blocked_start)
                stop_calls_at_close = list(driver.stop_calls)

        self.assertEqual("starting", state)
        for failure in (conflicting_start, conflicting_stop):
            self.assertEqual("browser_state_changed", self.code_of(failure))
        self.assertIsNone(started)
        self.assertEqual([None], driver.start_calls)
        self.assertEqual([], stop_calls_at_close)

    def test_stop_in_progress_rejects_other_lifecycle_requests(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            stop_gate = driver.block_stop()
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.start(
                    root,
                    request_id="start-before-blocked-stop",
                )
                blocked_stop = self.stop_task()
                self.assertTrue(stop_gate.entered.wait(HANG_GUARD_SECONDS))
                state = self.browser_state()
                conflicting_start = self.start(
                    root,
                    request_id="start-during-stop",
                )
                conflicting_stop = self.stop()
                stop_gate.release()
                stopped = self.settled(blocked_stop)

        self.assertEqual("stopped", state)
        for failure in (conflicting_start, conflicting_stop):
            self.assertEqual("browser_state_changed", self.code_of(failure))
        self.assertIsNone(stopped)
        self.assertEqual([None], driver.stop_calls)

    def test_internal_recovery_is_serialized_observable_and_can_fail(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            recovery_gate = driver.block_recovery()
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-recovery",
                )
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                self.assertTrue(recovery_gate.entered.wait(HANG_GUARD_SECONDS))
                state = self.browser_state()
                conflicting_stop = self.stop()
                conflicting_start = self.start(
                    root,
                    request_id="start-during-recovery",
                )
                recovery_gate.release()
                recovering.result(HANG_GUARD_SECONDS)
                recovered_state = self.browser_state()
                recovered_tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-recovery",
                )

                driver.recover_gate = None
                driver.recover_failures = 1
                failed_recovery = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                with self.assertRaisesRegex(RuntimeError, "recovery failed"):
                    failed_recovery.result(HANG_GUARD_SECONDS)
                failed_state = self.browser_state()
                stop_calls_at_close = list(driver.stop_calls)

        self.assertEqual("recovering", state)
        for failure in (conflicting_stop, conflicting_start):
            self.assertEqual("browser_state_changed", self.code_of(failure))
        self.assertEqual("running", recovered_state)
        recovered_tab_result = cast("Mapping[str, object]", recovered_tabs["result"])
        recovered_tab_items = cast(
            "list[Mapping[str, object]]", recovered_tab_result["tabs"]
        )
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in recovered_tab_items])
        self.assertEqual("failed", failed_state)
        self.assertEqual([None, None], driver.recover_calls)
        self.assertEqual([], stop_calls_at_close)

    def test_external_page_close_during_starting_replaces_the_closed_tab(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _CloseSeededTabDuringStartingDriver()
            with RunningBroker(
                self.broker(root, driver),
                start_browser=False,
            ):
                started = self.start(
                    root,
                    request_id="start-with-external-close",
                    sessions=(self.default_session, self.second_session),
                )
                first_tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="first-tabs-after-start-close",
                )
                second_tabs = self.request(
                    root,
                    self.second_session,
                    "tab.list",
                    request_id="second-tabs-after-start-close",
                )
                open_tabs = set(driver.tabs)

        self.assertIsNone(started)
        self.assertEqual(["tab-3"], tab_ids(first_tabs))
        self.assertEqual(["tab-2"], tab_ids(second_tabs))
        self.assertEqual({"tab-2", "tab-3"}, open_tabs)

    def test_timed_out_owned_creation_preserves_timeout_behavior(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-timed-out-owned-creation",
                )
                creation_gate = driver.block_create_tab()
                with open_as(
                    root / "broker.sock",
                    self.default_session,
                    request_id="timed-out-owned-creation",
                    operation="tab.new",
                    arguments={"timeout_ms": 1},
                ) as creation:
                    self.assertEqual("accepted", receive_message(creation)["type"])
                    self.assertTrue(creation_gate.entered.wait(HANG_GUARD_SECONDS))
                    timed_out = receive_message(creation)

                async def request_tasks_done() -> bool:
                    return all(
                        task.done() for task in running.broker._requests.values()
                    )

                self.assertTrue(
                    asyncio.run_coroutine_threadsafe(
                        request_tasks_done(), running.loop
                    ).result(HANG_GUARD_SECONDS)
                )
                open_tabs = set(driver.tabs)

        self.assertEqual("failed", timed_out["status"])
        self.assertEqual("unknown_outcome", error_of(timed_out)["code"])
        self.assertEqual({"tab-1"}, open_tabs)

    def test_cancelled_broker_close_drains_external_replacement_then_stops_browser(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            running = RunningBroker(self.broker(root, driver), start_browser=False)
            running.__enter__()
            try:
                self.start(
                    root,
                    request_id="start-before-cancelled-broker-close",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(replacement_gate.entered.wait(HANG_GUARD_SECONDS))

                async def begin_close() -> asyncio.Task[None]:
                    return asyncio.ensure_future(running.broker.close())

                closing = asyncio.run_coroutine_threadsafe(
                    begin_close(), running.loop
                ).result(HANG_GUARD_SECONDS)

                async def wait_for_close_drain() -> None:
                    while running.broker._server is not None:
                        await asyncio.sleep(0)

                asyncio.run_coroutine_threadsafe(
                    wait_for_close_drain(), running.loop
                ).result(HANG_GUARD_SECONDS)
                running.loop.call_soon_threadsafe(closing.cancel)
                replacement_gate.release()

                async def finish_close() -> bool:
                    await asyncio.wait({closing})
                    return closing.cancelled()

                self.assertTrue(
                    asyncio.run_coroutine_threadsafe(
                        finish_close(), running.loop
                    ).result(HANG_GUARD_SECONDS)
                )
            finally:
                running.loop.call_soon_threadsafe(running.loop.stop)
                running.thread.join(HANG_GUARD_SECONDS)
                running.loop.close()

        self.assertEqual(3, driver.next_tab)
        self.assertEqual([None], driver.stop_calls)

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
                self.start(
                    root,
                    request_id="start-before-recovery-close-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                with self.assertRaisesRegex(RuntimeError, "fake tab creation failed"):
                    recovering.result(HANG_GUARD_SECONDS)
                status = self.browser_state()
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-recovery-close-failure",
                )
                open_tabs = set(driver.tabs)

        self.assertEqual("running", status)
        self.assertEqual(["tab-2"], tab_ids(tabs))
        self.assertEqual({"tab-2"}, open_tabs)

    def test_requested_close_timeout_reconciles_after_physical_close(self) -> None:
        driver = _GatedCloseDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver), start_browser=False):
                self.start(
                    root,
                    request_id="start-before-requested-close-timeout",
                )
                with open_as(
                    root / "broker.sock",
                    self.default_session,
                    request_id="requested-close-timeout",
                    operation="tab.close",
                    arguments={"tab_id": "tab-1", "timeout_ms": 1},
                ) as close_request:
                    self.assertEqual("accepted", receive_message(close_request)["type"])
                    self.assertTrue(driver.close_called.wait(HANG_GUARD_SECONDS))
                    self.assertTrue(driver.close_gate.entered.wait(HANG_GUARD_SECONDS))
                    time.sleep(0.05)
                    driver.close_gate.release()
                    closed = receive_message(close_request)
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-requested-close-timeout",
                )
                open_tabs = set(driver.tabs)

        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", error_of(closed)["code"])
        self.assertEqual(["tab-2"], tab_ids(tabs))
        self.assertEqual({"tab-2"}, open_tabs)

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
                self.start(
                    root,
                    request_id="start-before-requested-close",
                )
                self.request(
                    root,
                    self.default_session,
                    "page.snapshot",
                    request_id="snapshot-before-requested-close",
                )
                closed = self.request(
                    root,
                    self.default_session,
                    "tab.close",
                    request_id="requested-close",
                    arguments={"tab_id": "tab-1"},
                )
                generation = observations.generation(DEFAULT_WORKSPACE_ID, "tab-1")

        self.assertEqual("succeeded", closed["status"])
        self.assertEqual(1, generation)

    def test_external_page_close_and_resolve_create_one_replacement(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-resolve-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(replacement_gate.entered.wait(HANG_GUARD_SECONDS))
                with open_as(
                    root / "broker.sock",
                    self.default_session,
                    request_id="resolve-during-external-close",
                    operation="page.get_url",
                    arguments={},
                ) as connection:
                    self.assertEqual("accepted", receive_message(connection)["type"])
                    replacement_gate.release()
                    result = receive_message(connection)

        self.assertEqual("succeeded", result["status"])
        self.assertEqual("about:blank", result_of(result)["url"])
        self.assertEqual(2, driver.create_tab_calls)

    def test_tab_list_waits_for_external_last_tab_replacement(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-list-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(replacement_gate.entered.wait(HANG_GUARD_SECONDS))
                with open_as(
                    root / "broker.sock",
                    self.default_session,
                    request_id="list-during-external-replacement",
                    operation="tab.list",
                    arguments={},
                ) as listing:
                    self.assertEqual("accepted", receive_message(listing)["type"])
                    listing.settimeout(0.05)
                    with self.assertRaises(TimeoutError):
                        receive_message(listing)
                    listing.settimeout(HANG_GUARD_SECONDS)
                    replacement_gate.release()
                    listed = receive_message(listing)
                open_tabs = set(driver.tabs)

        self.assertEqual("succeeded", listed["status"])
        self.assertEqual(["tab-2"], tab_ids(listed))
        self.assertEqual({"tab-2"}, open_tabs)

    def test_stop_waits_for_external_replacement_before_resetting_tabs(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-stop-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(replacement_gate.entered.wait(HANG_GUARD_SECONDS))
                stopping = self.stop_task()
                time.sleep(0.05)
                self.assertEqual([], driver.stop_calls)
                replacement_gate.release()
                stopped = self.settled(stopping)
                driver.create_tab_gate = None
                started = self.start(
                    root,
                    request_id="restart-after-stop-close-race",
                )
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-stop-close-race",
                )
                open_tabs = set(driver.tabs)

        self.assertIsNone(stopped)
        self.assertIsNone(started)
        self.assertEqual(["tab-2"], tab_ids(tabs))
        self.assertEqual(set(), open_tabs)

    def test_recovery_waits_for_external_replacement_before_resetting_tabs(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-recovery-close-race",
                )
                replacement_gate = driver.block_create_tab()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(replacement_gate.entered.wait(HANG_GUARD_SECONDS))
                recovering = asyncio.run_coroutine_threadsafe(
                    running.broker._recover_browser(), running.loop
                )
                self.assertEqual([], driver.recover_calls)
                replacement_gate.release()
                driver.create_tab_gate = None
                recovering.result(HANG_GUARD_SECONDS)
                tabs = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="tabs-after-recovery-close-race",
                )
                open_tabs = set(driver.tabs)

        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(["tab-2"], tab_ids(tabs))
        self.assertEqual(set(), open_tabs)

    def test_stop_surfaces_external_replacement_failure(self) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-stop-replacement-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                stopped = self.stop()
                status = self.browser_state()
                stop_calls_at_close = list(driver.stop_calls)

        self.assertIsInstance(stopped, RuntimeError)
        self.assertEqual("failed", status)
        self.assertEqual([None], stop_calls_at_close)

    def test_external_replacement_failure_is_scoped_to_the_owning_workspace(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 3
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver),
                start_browser=False,
            ) as running:
                self.start(
                    root,
                    request_id="start-before-scoped-replacement-failure",
                    sessions=(self.default_session, self.second_session),
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                failed = self.request(
                    root,
                    self.second_session,
                    "page.get_url",
                    request_id="page-get-url-other-workspace",
                    arguments={"tab_id": "tab-1"},
                )
                self.assertEqual([], driver.recover_calls)
                owner_failure = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="page-get-url-owning-workspace",
                    arguments={"tab_id": "tab-1"},
                )

        self.assertEqual("failed", failed["status"])
        self.assertEqual("not_found", error_of(failed)["code"])
        self.assertEqual("browser_crashed", error_of(owner_failure)["code"])

    def test_tab_list_surfaces_external_replacement_failure_and_recovers(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver), start_browser=False
            ) as running:
                self.start(
                    root,
                    request_id="start-before-replacement-failure",
                )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                failed = self.request(
                    root,
                    self.default_session,
                    "tab.list",
                    request_id="replacement-failure",
                )
                status = self.browser_state()

        self.assertEqual("failed", failed["status"])
        self.assertEqual("browser_crashed", error_of(failed)["code"])
        self.assertEqual("running", status)
        self.assertEqual([None], driver.recover_calls)
        self.assertEqual(2, driver.create_tab_calls)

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
                self.start(
                    root,
                    request_id="start-before-external-close",
                )
                initial = self.request(
                    root,
                    self.default_session,
                    "page.snapshot",
                    request_id="snapshot-before-external-close",
                )
                capture_gate = driver.block_capture()
                with open_as(
                    root / "broker.sock",
                    self.default_session,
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
                    self.assertTrue(capture_gate.entered.wait(HANG_GUARD_SECONDS))
                    asyncio.run_coroutine_threadsafe(
                        driver.emit_page_closed("tab-1"), running.loop
                    ).result(HANG_GUARD_SECONDS)
                    capture_gate.release()
                    racing = receive_message(snapshot_request)
                replacement = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="get-replacement-after-external-close",
                )

        self.assertEqual("succeeded", initial["status"])
        self.assertEqual("failed", racing["status"])
        self.assertEqual(
            {
                "code": "browser_state_changed",
                "detail": "the page changed while it was observed; re-observe before acting",
            },
            racing["error"],
        )
        self.assertEqual({}, observations.active_refs(DEFAULT_WORKSPACE_ID, "tab-1"))
        self.assertEqual("succeeded", replacement["status"])
        self.assertEqual("about:blank", result_of(replacement)["url"])
        self.assertEqual(2, driver.create_tab_calls)

    def test_non_browser_operations_remain_available_while_the_browser_is_failed(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FakeDriver()
            driver.start_failures = 1
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY),
                start_browser=False,
            ):
                browser_request = self.request(
                    root,
                    self.default_session,
                    "page.get_url",
                    request_id="failed-browser-request",
                )
                request_status = self.request(
                    root,
                    self.default_session,
                    "request.status",
                    request_id="lookup-failed-request",
                    arguments={"request_id": "failed-browser-request"},
                )
                state = self.browser_state()

        self.assertEqual("failed", browser_request["status"])
        self.assertEqual("browser_unavailable", error_of(browser_request)["code"])
        self.assertEqual(
            {
                "request_id": "failed-browser-request",
                "status": "failed",
            },
            result_of(request_status),
        )
        self.assertEqual("failed", state)
        self.assertEqual([None], driver.start_calls)


if __name__ == "__main__":
    unittest.main()
