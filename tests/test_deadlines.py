from __future__ import annotations

import asyncio
import tempfile
import threading
import unittest
from collections.abc import Callable
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.deadlines import Deadline
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    VisibleInputMarker,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
)


class _ManualClock:
    def __init__(self) -> None:
        self._time = 0.0
        self._waiters: list[tuple[float, asyncio.Event]] = []
        self._watched_deadlines: dict[float, threading.Event] = {}

    def time(self) -> float:
        return self._time

    async def sleep_until(self, deadline: float) -> None:
        if self._time >= deadline:
            return
        waiter = asyncio.Event()
        self._waiters.append((deadline, waiter))
        watched = self._watched_deadlines.get(deadline)
        if watched is not None:
            watched.set()
        await waiter.wait()

    def watch(self, deadline: float) -> threading.Event:
        watched = threading.Event()
        self._watched_deadlines[deadline] = watched
        return watched

    async def advance_to(
        self, when: float, before_wake: Callable[[], None] | None = None
    ) -> None:
        if when < self._time:
            raise ValueError("manual clock cannot move backwards")
        self._time = when
        if before_wake is not None:
            before_wake()
        ready = [item for item in self._waiters if item[0] <= when]
        self._waiters = [item for item in self._waiters if item[0] > when]
        for _, waiter in ready:
            waiter.set()
        await asyncio.sleep(0)


class _BlockingTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_started = threading.Event()
        self._title_release = asyncio.Event()

    async def get_title(self, tab_id: str) -> str:
        self.title_started.set()
        await self._title_release.wait()
        return await super().get_title(tab_id)

    def release_title(self, running: RunningBroker) -> None:
        running.loop.call_soon_threadsafe(self._title_release.set)

    def release_title_now(self) -> None:
        self._title_release.set()


class _BlockingBeforeVisibleInputDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        self.actionability_wait_started = threading.Event()
        self._release = asyncio.Event()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        self.actionability_wait_started.set()
        await self._release.wait()
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))


class _BlockingFirstClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        self.first_click_started = threading.Event()
        self._first_click_release = asyncio.Event()

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        if len(self.action_calls) == 1:
            self.first_click_started.set()
            await self._first_click_release.wait()

    def release_first_click(self, running: RunningBroker) -> None:
        running.loop.call_soon_threadsafe(self._first_click_release.set)


class PausableDeadlineTests(unittest.IsolatedAsyncioTestCase):
    async def test_paused_wait_does_not_consume_deadline_budget(self) -> None:
        clock = _ManualClock()
        gate = asyncio.Event()
        deadline = Deadline(clock, 10)
        waiting = asyncio.create_task(deadline.run(gate.wait()))
        await asyncio.sleep(0)

        await clock.advance_to(0.005)
        deadline.pause()
        await asyncio.sleep(0)
        await clock.advance_to(10.000)
        deadline.resume()
        await asyncio.sleep(0)
        await clock.advance_to(10.005, gate.set)

        await waiting


class DeadlineContractTests(unittest.TestCase):
    credential = "a1" * 32
    second_credential = "b2" * 32
    administrator_credential = "administrator-credential"

    def broker(self, root: Path, driver: FakeDriver, clock: _ManualClock) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="worker",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
                WorkspaceCredential.create(
                    principal="second",
                    workspace_id="workspace-2",
                    credential=self.second_credential,
                ),
            ),
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="administrator",
                    credential=self.administrator_credential,
                ),
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            clock=clock,
        )

    @staticmethod
    def advance(
        running: RunningBroker,
        clock: _ManualClock,
        when: float,
        before_wake: Callable[[], None] | None = None,
    ) -> None:
        asyncio.run_coroutine_threadsafe(
            clock.advance_to(when, before_wake), running.loop
        ).result(2)

    def test_takeover_wait_consumes_neither_deadline(self) -> None:
        clock = _ManualClock()
        execution_timer_started = clock.watch(0.010)
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="begin-takeover",
                    operation="admin.takeover.begin",
                    arguments={},
                ) as begin:
                    self.assertEqual("accepted", receive_message(begin)["type"])
                    self.assertEqual("succeeded", receive_message(begin)["status"])

                parked = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="parked-title",
                    operation="page.get_title",
                    arguments={"queue_timeout_ms": 5, "timeout_ms": 10},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    self.assertTrue(execution_timer_started.wait(2))
                    self.advance(running, clock, 1.0)
                    self.assertEqual([], driver.get_title_calls)

                    with open_command_request(
                        root / "broker.sock",
                        self.administrator_credential,
                        request_id="release-takeover",
                        operation="admin.takeover.release",
                        arguments={},
                    ) as release:
                        self.assertEqual("accepted", receive_message(release)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(release)["status"]
                        )
                    terminal = receive_message(parked)

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual(["tab-1"], driver.get_title_calls)

    def test_queue_wait_paused_by_takeover_keeps_its_remaining_budget(self) -> None:
        clock = _ManualClock()
        queued_timer_started = clock.watch(0.010)
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                first = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="blocking-title",
                    operation="page.get_title",
                    arguments={},
                )
                queued = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="queued-url",
                    operation="page.get_url",
                    arguments={"queue_timeout_ms": 10},
                )
                with first, queued:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    self.assertTrue(driver.title_started.wait(2))
                    self.assertTrue(queued_timer_started.wait(2))
                    with open_command_request(
                        root / "broker.sock",
                        self.administrator_credential,
                        request_id="begin-takeover",
                        operation="admin.takeover.begin",
                        arguments={},
                    ) as begin:
                        self.assertEqual("accepted", receive_message(begin)["type"])
                        self.assertEqual("succeeded", receive_message(begin)["status"])
                    self.advance(running, clock, 1.0)
                    with open_command_request(
                        root / "broker.sock",
                        self.administrator_credential,
                        request_id="release-takeover",
                        operation="admin.takeover.release",
                        arguments={},
                    ) as release:
                        self.assertEqual("accepted", receive_message(release)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(release)["status"]
                        )
                    driver.release_title(running)
                    first_terminal = receive_message(first)
                    self.assertEqual("accepted", receive_message(queued)["type"])
                    queued_terminal = receive_message(queued)

        self.assertEqual("succeeded", first_terminal["status"])
        self.assertEqual("succeeded", queued_terminal["status"])
        self.assertEqual(["tab-1"], driver.get_url_calls)

    def test_takeover_release_rejects_parked_action_and_invalidates_refs(self) -> None:
        clock = _ManualClock()
        driver = FakeDriver("https://example.test/")
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)):
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="snapshot-before-takeover",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])
                with open_command_request(
                    root / "broker.sock",
                    self.administrator_credential,
                    request_id="begin-takeover",
                    operation="admin.takeover.begin",
                    arguments={},
                ) as begin:
                    self.assertEqual("accepted", receive_message(begin)["type"])
                    self.assertEqual("succeeded", receive_message(begin)["status"])

                parked = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="parked-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                with parked:
                    self.assertEqual("accepted", receive_message(parked)["type"])
                    with open_command_request(
                        root / "broker.sock",
                        self.administrator_credential,
                        request_id="release-takeover",
                        operation="admin.takeover.release",
                        arguments={},
                    ) as release:
                        self.assertEqual("accepted", receive_message(release)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(release)["status"]
                        )
                    parked_terminal = receive_message(parked)

                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="stale-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as stale:
                    self.assertEqual("accepted", receive_message(stale)["type"])
                    stale_terminal = receive_message(stale)

        self.assertEqual("failed", parked_terminal["status"])
        parked_error = parked_terminal["error"]
        if not isinstance(parked_error, dict):
            self.fail("parked action error is not an object")
        self.assertEqual("browser_state_changed", parked_error["code"])
        self.assertEqual("failed", stale_terminal["status"])
        stale_error = stale_terminal["error"]
        if not isinstance(stale_error, dict):
            self.fail("stale action error is not an object")
        self.assertEqual("stale_ref", stale_error["code"])
        self.assertEqual([], driver.action_calls)

    def test_observation_expires_after_its_execution_timeout(self) -> None:
        clock = _ManualClock()
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with (
                RunningBroker(self.broker(root, driver, clock)) as running,
                open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="timed-title",
                    operation="page.get_title",
                    arguments={"timeout_ms": 10, "queue_timeout_ms": 120_000},
                ) as connection,
            ):
                self.assertEqual("accepted", receive_message(connection)["type"])
                self.assertTrue(driver.title_started.wait(2))
                self.advance(running, clock, 0.011)
                terminal = receive_message(connection)

        self.assertEqual(
            {
                "type": "result",
                "request_id": "timed-title",
                "status": "failed",
                "error": {
                    "code": "wait_timeout",
                    "detail": "request exceeded its execution timeout",
                },
            },
            terminal,
        )

    def test_observation_completing_at_execution_deadline_succeeds(self) -> None:
        clock = _ManualClock()
        execution_timer_started = clock.watch(0.010)
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with (
                RunningBroker(self.broker(root, driver, clock)) as running,
                open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="boundary-title",
                    operation="page.get_title",
                    arguments={"timeout_ms": 10},
                ) as connection,
            ):
                self.assertEqual("accepted", receive_message(connection)["type"])
                self.assertTrue(driver.title_started.wait(2))
                self.assertTrue(execution_timer_started.wait(2))
                self.advance(
                    running,
                    clock,
                    0.010,
                    before_wake=driver.release_title_now,
                )
                terminal = receive_message(connection)

        self.assertEqual("succeeded", terminal["status"])

    def test_queue_expiry_does_not_invoke_the_queued_command_driver_call(self) -> None:
        clock = _ManualClock()
        queue_timer_started = clock.watch(0.010)
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                first = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="blocking-title",
                    operation="page.get_title",
                    arguments={},
                )
                queued = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="queued-close",
                    operation="tab.close",
                    arguments={
                        "tab_id": "tab-1",
                        "queue_timeout_ms": 10,
                    },
                )
                with first, queued:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    self.assertTrue(driver.title_started.wait(2))
                    try:
                        self.assertTrue(queue_timer_started.wait(2))
                        self.advance(running, clock, 0.010)
                        self.assertEqual("accepted", receive_message(queued)["type"])
                        queued_terminal = receive_message(queued)
                    finally:
                        driver.release_title(running)
                    first_terminal = receive_message(first)

        self.assertEqual("succeeded", first_terminal["status"])
        self.assertEqual(
            {
                "code": "queue_timeout",
                "detail": "request waited past the queue deadline without starting",
            },
            queued_terminal["error"],
        )
        self.assertEqual([], driver.closed_tabs)

    def test_action_timeout_before_visible_input_has_a_known_outcome(self) -> None:
        clock = _ManualClock()
        execution_timer_started = clock.watch(10.0)
        driver = _BlockingBeforeVisibleInputDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="snapshot-before-timeout",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="pre-input-click-timeout",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as click:
                    self.assertEqual("accepted", receive_message(click)["type"])
                    self.assertTrue(driver.actionability_wait_started.wait(2))
                    self.assertTrue(execution_timer_started.wait(2))
                    self.advance(running, clock, 10.0)
                    terminal = receive_message(click)

        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        if not isinstance(error, dict):
            self.fail("terminal error is not an object")
        self.assertEqual("wait_timeout", error["code"])
        self.assertEqual([], driver.action_calls)

    def test_action_uses_registry_execution_default_and_returns_unknown_outcome(
        self,
    ) -> None:
        clock = _ManualClock()
        execution_timer_started = clock.watch(10.0)
        driver = _BlockingFirstClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="snapshot",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])
                with open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="default-click-timeout",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as click:
                    self.assertEqual("accepted", receive_message(click)["type"])
                    self.assertTrue(driver.first_click_started.wait(2))
                    self.assertTrue(execution_timer_started.wait(2))
                    self.advance(running, clock, 10.0)
                    terminal = receive_message(click)

        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        if not isinstance(error, dict):
            self.fail("terminal error is not an object")
        self.assertEqual("unknown_outcome", error["code"])
        self.assertEqual(1, len(driver.action_calls))

    def test_visible_input_queue_wait_does_not_consume_execution_timeout(self) -> None:
        clock = _ManualClock()
        driver = _BlockingFirstClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(self.broker(root, driver, clock)) as running:
                for index, credential in enumerate(
                    (self.credential, self.second_credential), start=1
                ):
                    with open_command_request(
                        root / "broker.sock",
                        credential,
                        request_id=f"snapshot-{index}",
                        operation="page.snapshot",
                        arguments={},
                    ) as snapshot:
                        self.assertEqual("accepted", receive_message(snapshot)["type"])
                        self.assertEqual(
                            "succeeded", receive_message(snapshot)["status"]
                        )

                first = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="first-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                with first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    self.assertTrue(driver.first_click_started.wait(2))
                    visible_queue_timer_started = clock.watch(120.0)
                    second = open_command_request(
                        root / "broker.sock",
                        self.second_credential,
                        request_id="second-click",
                        operation="page.click",
                        arguments={
                            "ref": "@e1",
                            "timeout_ms": 10,
                            "queue_timeout_ms": 120_000,
                        },
                    )
                    with second:
                        self.assertEqual("accepted", receive_message(second)["type"])
                        self.assertTrue(visible_queue_timer_started.wait(2))
                        self.advance(running, clock, 0.011)
                        driver.release_first_click(running)
                        first_terminal = receive_message(first)
                        second_terminal = receive_message(second)

        self.assertEqual("succeeded", first_terminal["status"])
        self.assertEqual("succeeded", second_terminal["status"])
        self.assertEqual(2, len(driver.action_calls))


if __name__ == "__main__":
    unittest.main()
