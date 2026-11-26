from __future__ import annotations

import asyncio
import tempfile
import threading
import unittest
from collections.abc import Callable
from pathlib import Path

from betake.broker import Broker
from betake.controllable_clock import ControllableClock
from betake.deadlines import Deadline, run_within
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverPoint,
    DriverSnapshotDocument,
    VisibleInputMarker,
)
from betake.protocol.clock import AdvanceClock, ReadClock
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
)
from tests.hang_guard import HANG_GUARD_SECONDS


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
        point: DriverPoint | None = None,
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
        point: DriverPoint | None = None,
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


class ControllableClockTests(unittest.IsolatedAsyncioTestCase):
    async def test_an_advance_wakes_every_wait_it_reaches(self) -> None:
        clock = ControllableClock()
        woken: list[int] = []

        async def poll() -> None:
            for _ in range(3):
                await clock.sleep_until(clock.time() + 0.1)
                woken.append(round(clock.time() * 1_000_000))

        polling = asyncio.create_task(poll())
        reading = await clock.answer(AdvanceClock(us=300_000))
        polling.cancel()
        await asyncio.gather(polling, return_exceptions=True)

        self.assertEqual([100_000, 200_000, 300_000], woken)
        self.assertEqual((300_000, ()), (reading.monotonic_us, reading.waits_us))

    async def test_a_woken_wait_reads_a_time_at_or_past_its_deadline(self) -> None:
        clock = ControllableClock()
        await clock.answer(AdvanceClock(us=11_768))
        deadline = clock.time() + 60

        async def wait() -> bool:
            await clock.sleep_until(deadline)
            return clock.time() >= deadline

        waiting = asyncio.create_task(wait())
        reading = await clock.answer(AdvanceClock(us=60_000_000))

        self.assertEqual((60_011_768, ()), (reading.monotonic_us, reading.waits_us))
        self.assertTrue(await waiting)

    async def test_an_answer_waits_for_each_watched_adapter_to_sync(self) -> None:
        clock = ControllableClock()
        replies: list[str] = []

        class Adapter:
            synced = False

            async def sync(self) -> None:
                await asyncio.sleep(0.01)
                replies.append("reply")
                self.synced = True

        unwatched = await clock.answer(ReadClock())
        replies_before_watching = list(replies)
        clock.watch_adapter(Adapter())
        watched = await clock.answer(ReadClock())

        self.assertEqual(([], ["reply"]), (replies_before_watching, replies))
        self.assertEqual(unwatched, watched)


class RunWithinTests(unittest.IsolatedAsyncioTestCase):
    async def test_work_that_answers_its_cancellation_keeps_its_answer(self) -> None:
        async def stubborn() -> str:
            try:
                await asyncio.Event().wait()
            except asyncio.CancelledError:
                return "answered"
            return "finished"

        clock = ControllableClock()
        within = asyncio.create_task(run_within(clock, stubborn(), 0.5))
        await clock.answer(AdvanceClock(us=500_000))

        self.assertEqual(await asyncio.wait_for(stubborn(), 0.001), await within)


class DeadlineContractTests(unittest.TestCase):
    second_session = "second"

    def broker(self, root: Path, driver: FakeDriver, clock: _ManualClock) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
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
        ).result(HANG_GUARD_SECONDS)

    def test_observation_expires_after_its_execution_timeout(self) -> None:
        clock = _ManualClock()
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with (
                RunningBroker(self.broker(root, driver, clock)) as running,
                open_command_request(
                    root / "broker.sock",
                    request_id="timed-title",
                    operation="page.get_title",
                    arguments={"timeout_ms": 10, "queue_timeout_ms": 120_000},
                ) as connection,
            ):
                self.assertEqual("accepted", receive_message(connection)["type"])
                self.assertTrue(driver.title_started.wait(HANG_GUARD_SECONDS))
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
                    request_id="boundary-title",
                    operation="page.get_title",
                    arguments={"timeout_ms": 10},
                ) as connection,
            ):
                self.assertEqual("accepted", receive_message(connection)["type"])
                self.assertTrue(driver.title_started.wait(HANG_GUARD_SECONDS))
                self.assertTrue(execution_timer_started.wait(HANG_GUARD_SECONDS))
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
                    request_id="blocking-title",
                    operation="page.get_title",
                    arguments={},
                )
                queued = open_command_request(
                    root / "broker.sock",
                    request_id="queued-close",
                    operation="tab.close",
                    arguments={
                        "tab_id": "tab-1",
                        "queue_timeout_ms": 10,
                    },
                )
                with first, queued:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    self.assertTrue(driver.title_started.wait(HANG_GUARD_SECONDS))
                    try:
                        self.assertTrue(queue_timer_started.wait(HANG_GUARD_SECONDS))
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
                    request_id="snapshot-before-timeout",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])
                with open_command_request(
                    root / "broker.sock",
                    request_id="pre-input-click-timeout",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as click:
                    self.assertEqual("accepted", receive_message(click)["type"])
                    self.assertTrue(
                        driver.actionability_wait_started.wait(HANG_GUARD_SECONDS)
                    )
                    self.assertTrue(execution_timer_started.wait(HANG_GUARD_SECONDS))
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
                    request_id="snapshot",
                    operation="page.snapshot",
                    arguments={},
                ) as snapshot:
                    self.assertEqual("accepted", receive_message(snapshot)["type"])
                    self.assertEqual("succeeded", receive_message(snapshot)["status"])
                with open_command_request(
                    root / "broker.sock",
                    request_id="default-click-timeout",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                ) as click:
                    self.assertEqual("accepted", receive_message(click)["type"])
                    self.assertTrue(driver.first_click_started.wait(HANG_GUARD_SECONDS))
                    self.assertTrue(execution_timer_started.wait(HANG_GUARD_SECONDS))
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
                for index, session in enumerate((None, self.second_session), start=1):
                    with open_command_request(
                        root / "broker.sock",
                        session=session,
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
                    request_id="first-click",
                    operation="page.click",
                    arguments={"ref": "@e1"},
                )
                with first:
                    self.assertEqual("accepted", receive_message(first)["type"])
                    self.assertTrue(driver.first_click_started.wait(HANG_GUARD_SECONDS))
                    visible_queue_timer_started = clock.watch(120.0)
                    second = open_command_request(
                        root / "broker.sock",
                        session=self.second_session,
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
                        self.assertTrue(
                            visible_queue_timer_started.wait(HANG_GUARD_SECONDS)
                        )
                        self.advance(running, clock, 0.011)
                        driver.release_first_click(running)
                        first_terminal = receive_message(first)
                        second_terminal = receive_message(second)

        self.assertEqual("succeeded", first_terminal["status"])
        self.assertEqual("succeeded", second_terminal["status"])
        self.assertEqual(2, len(driver.action_calls))


if __name__ == "__main__":
    unittest.main()
