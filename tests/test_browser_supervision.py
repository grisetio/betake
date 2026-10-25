from __future__ import annotations

import asyncio
import tempfile
import threading
import time
import unittest
from collections.abc import Callable, Mapping
from datetime import datetime
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.deadlines import DeadlineExpired
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    NavigationFailureReason,
    VisibleInputMarker,
    invalid_target,
    navigation_failure,
)
from live_web.journal import SQLiteJournal
from live_web.supervision import SupervisionPolicy
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_command_request,
    receive_message,
)

ADMINISTRATOR = DEFAULT_ADMINISTRATOR_CREDENTIAL
FIRST_WORKSPACE = "supervision-workspace-one"
SECOND_WORKSPACE = "supervision-workspace-two"

BACKOFF = SupervisionPolicy(
    initial_delay=0.0,
    backoff_base=2.0,
    backoff_factor=2.0,
    backoff_cap=8.0,
    stable_after=100.0,
    watchdog_interval=15.0,
    restart_hint=5.0,
    probe_timeout=5.0,
    probe_attempts=1,
)


class _ManualClock:
    def __init__(self) -> None:
        self.now = 0.0
        self._waiters: list[tuple[float, asyncio.Event]] = []

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        if self.now >= deadline:
            return
        item = (deadline, asyncio.Event())
        self._waiters.append(item)
        try:
            await item[1].wait()
        finally:
            if item in self._waiters:
                self._waiters.remove(item)

    async def advance_to(self, when: float) -> None:
        self.now = when
        for item in [item for item in self._waiters if item[0] <= when]:
            self._waiters.remove(item)
            item[1].set()
        await asyncio.sleep(0)
        await asyncio.sleep(0)


class _FailingDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_failure: BaseException | None = None
        self.title_kills_browser = False
        self.navigation_error: BaseException | None = None
        self.select_error: BaseException | None = None
        self.click_error: BaseException | None = None
        self.title_arrivals = 0
        self.title_barrier: asyncio.Event | None = None
        self.title_barrier_size = 0

    async def get_title(self, tab_id: str) -> str:
        if self.title_failure is None:
            return await super().get_title(tab_id)
        self.title_arrivals += 1
        if self.title_barrier is not None:
            if self.title_arrivals >= self.title_barrier_size:
                self.title_barrier.set()
            await self.title_barrier.wait()
        failure = self.title_failure
        self.title_failure = None
        if self.title_kills_browser:
            self.crash()
        raise failure

    async def navigate(self, tab_id: str, url: str, **kwargs: object):  # type: ignore[override]
        if self.navigation_error is not None:
            raise self.navigation_error
        return await super().navigate(tab_id, url, **kwargs)  # type: ignore[arg-type]

    async def select(
        self,
        tab_id: str,
        value: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        if self.select_error is not None:
            raise self.select_error
        await super().select(
            tab_id, value, target=target, mark_visible_input=mark_visible_input
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        if self.click_error is not None:
            mark_visible_input()
            raise self.click_error
        await super().click(
            tab_id, target=target, mark_visible_input=mark_visible_input
        )


def _snapshot_with_button() -> DriverPageSnapshot:
    return DriverPageSnapshot(
        url="about:blank",
        document=DriverSnapshotDocument(
            (
                DriverAccessibilityNode(
                    "button", "Save", target=object(), interactive=True
                ),
            )
        ),
    )


class SupervisionPolicyTests(unittest.TestCase):
    def test_restart_delay_is_immediate_then_exponential_then_capped(self) -> None:
        policy = SupervisionPolicy(
            initial_delay=0.0, backoff_base=1.0, backoff_factor=2.0, backoff_cap=60.0
        )

        self.assertEqual(
            [0.0, 0.0, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0],
            [policy.restart_delay(failures) for failures in range(10)],
        )

    def test_restart_delay_stays_at_the_cap_for_unbounded_failure_counts(self) -> None:
        policy = SupervisionPolicy(backoff_cap=60.0)

        self.assertEqual(60.0, policy.restart_delay(10_000))

    def test_retry_hint_is_a_positive_whole_number_that_covers_the_wait(self) -> None:
        policy = SupervisionPolicy(restart_hint=5.0)

        self.assertEqual(5, policy.retry_hint_seconds(0.0))
        self.assertEqual(8, policy.retry_hint_seconds(2.1))
        self.assertEqual(1, SupervisionPolicy(restart_hint=0.0).retry_hint_seconds(0.0))

    def test_invalid_policies_are_rejected(self) -> None:
        for invalid in (
            {"probe_attempts": 0},
            {"backoff_factor": 0.5},
            {"backoff_cap": -1.0},
            {"probe_timeout": float("inf")},
            {"watchdog_interval": float("nan")},
        ):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                SupervisionPolicy(**invalid)  # type: ignore[arg-type]


class _SupervisionTestCase(unittest.TestCase):
    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        *,
        supervision: SupervisionPolicy,
        clock: _ManualClock | None = None,
        journal_directory: Path | None = None,
        wall_clock: Callable[[], datetime] | None = None,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="one",
                    workspace_id="workspace-1",
                    credential=FIRST_WORKSPACE,
                ),
                WorkspaceCredential.create(
                    principal="two",
                    workspace_id="workspace-2",
                    credential=SECOND_WORKSPACE,
                ),
            ),
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="administrator", credential=ADMINISTRATOR
                ),
            ),
            driver=driver,
            supervision=supervision,
            clock=clock,
            wall_clock=wall_clock,
            journal_factory=(
                None
                if journal_directory is None
                else lambda: SQLiteJournal.open(journal_directory)
            ),
        )

    def request(
        self,
        root: Path,
        credential: str,
        operation: str,
        arguments: Mapping[str, object] | None = None,
        *,
        request_id: str | None = None,
    ) -> dict[str, object]:
        identifier = request_id or f"{operation}-{time.monotonic_ns()}"
        with open_command_request(
            root / "broker.sock",
            credential,
            request_id=identifier,
            operation=operation,
            arguments={} if arguments is None else dict(arguments),
        ) as connection:
            self.assertEqual(
                {"type": "accepted", "request_id": identifier},
                receive_message(connection),
            )
            return receive_message(connection)

    def status(self, root: Path) -> str:
        result = cast(
            "Mapping[str, object]",
            self.request(root, ADMINISTRATOR, "admin.status")["result"],
        )
        return cast("str", result["browser_state"])

    def error_code(self, response: Mapping[str, object]) -> str:
        return cast("str", cast("Mapping[str, object]", response["error"])["code"])

    def error_detail(self, response: Mapping[str, object]) -> str:
        return cast("str", cast("Mapping[str, object]", response["error"])["detail"])

    def tab_ids(self, root: Path) -> list[str]:
        result = cast(
            "Mapping[str, object]",
            self.request(root, FIRST_WORKSPACE, "tab.list")["result"],
        )
        return [
            cast("str", cast("Mapping[str, object]", tab)["tab_id"])
            for tab in cast("list[object]", result["tabs"])
        ]

    def wait_until(self, condition: Callable[[], bool]) -> None:
        deadline = time.monotonic() + 5
        while not condition():
            if time.monotonic() > deadline:
                self.fail("condition was not reached")
            time.sleep(0.005)

    def advance(self, running: RunningBroker, clock: _ManualClock, when: float) -> None:
        asyncio.run_coroutine_threadsafe(clock.advance_to(when), running.loop).result(5)


class HealthGatedRecoveryTests(_SupervisionTestCase):
    def assert_browser_untouched(
        self,
        root: Path,
        running: RunningBroker,
        driver: FakeDriver,
        generation: int,
        tabs: list[str],
    ) -> None:
        self.assertEqual([], driver.recover_calls)
        self.assertEqual(generation, running.broker._browser_generation)
        self.assertEqual("running", self.status(root))
        self.assertEqual(tabs, self.tab_ids(root))

    def test_typed_navigation_failure_neither_probes_nor_recovers(self) -> None:
        driver = _FailingDriver()
        driver.navigation_error = navigation_failure(
            NavigationFailureReason.CONNECTION_REFUSED
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ) as running:
                generation = running.broker._browser_generation
                tabs = self.tab_ids(root)
                failed = self.request(
                    root, FIRST_WORKSPACE, "page.open", {"url": "http://127.0.0.1:1/"}
                )
                self.assert_browser_untouched(root, running, driver, generation, tabs)
                driver.navigation_error = None
                reopened = self.request(
                    root, FIRST_WORKSPACE, "page.open", {"url": "https://ok.test/"}
                )

        self.assertEqual("navigation_failed", self.error_code(failed))
        self.assertIn("connection_refused", self.error_detail(failed))
        self.assertEqual(0, driver.health_calls)
        self.assertEqual("succeeded", reopened["status"])

    def test_invalid_target_keeps_the_browser_and_the_ref_usable(self) -> None:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ) as running:
                self.request(root, FIRST_WORKSPACE, "page.snapshot")
                generation = running.broker._browser_generation
                tabs = self.tab_ids(root)
                driver.select_error = invalid_target(
                    "select requires a native <select> element"
                )
                invalid = self.request(
                    root,
                    FIRST_WORKSPACE,
                    "page.select",
                    {"ref": "@e1", "value": "x"},
                )
                self.assert_browser_untouched(root, running, driver, generation, tabs)
                driver.select_error = None
                retried = self.request(
                    root,
                    FIRST_WORKSPACE,
                    "page.select",
                    {"ref": "@e1", "value": "x"},
                )

        self.assertEqual("invalid_target", self.error_code(invalid))
        self.assertEqual(0, driver.health_calls)
        self.assertEqual("succeeded", retried["status"])

    def test_engine_deadline_expiry_is_a_deadline_error_without_recovery(self) -> None:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        driver.title_failure = DeadlineExpired()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ) as running:
                self.request(root, FIRST_WORKSPACE, "page.snapshot")
                generation = running.broker._browser_generation
                tabs = self.tab_ids(root)
                read = self.request(root, FIRST_WORKSPACE, "page.get_title")
                driver.click_error = DeadlineExpired()
                click = self.request(
                    root, FIRST_WORKSPACE, "page.click", {"ref": "@e1"}
                )
                driver.click_error = None
                self.assert_browser_untouched(root, running, driver, generation, tabs)

        self.assertEqual("wait_timeout", self.error_code(read))
        self.assertEqual("unknown_outcome", self.error_code(click))
        self.assertEqual(0, driver.health_calls)

    def test_suspect_failure_with_a_passing_probe_leaves_generation_tabs_and_refs(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        driver.title_failure = RuntimeError("private engine failure")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ) as running:
                self.request(root, FIRST_WORKSPACE, "page.snapshot")
                generation = running.broker._browser_generation
                tabs = self.tab_ids(root)
                failed = self.request(root, FIRST_WORKSPACE, "page.get_title")
                self.assert_browser_untouched(root, running, driver, generation, tabs)
                click = self.request(
                    root, FIRST_WORKSPACE, "page.click", {"ref": "@e1"}
                )

        self.assertEqual("browser_crashed", self.error_code(failed))
        self.assertNotIn("private engine failure", repr(failed))
        self.assertEqual(1, driver.health_calls)
        self.assertEqual("succeeded", click["status"])

    def test_suspect_failure_with_a_failing_probe_restarts_once(self) -> None:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ) as running:
                self.request(root, FIRST_WORKSPACE, "page.snapshot")
                generation = running.broker._browser_generation
                failed = self.request(root, FIRST_WORKSPACE, "page.get_title")
                status = self.status(root)
                click = self.request(
                    root, FIRST_WORKSPACE, "page.click", {"ref": "@e1"}
                )
                after = running.broker._browser_generation

        self.assertEqual("browser_crashed", self.error_code(failed))
        self.assertEqual("running", status)
        self.assertEqual([None], driver.recover_calls)
        self.assertGreater(after, generation)
        self.assertEqual("not_found", self.error_code(click))

    def test_concurrent_failures_share_one_probe_and_one_restart(self) -> None:
        driver = _FailingDriver()
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        driver.title_barrier_size = 2
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ):
                driver.title_barrier = asyncio.Event()
                results: list[dict[str, object]] = []

                def call(credential: str) -> None:
                    results.append(self.request(root, credential, "page.get_title"))

                threads = [
                    threading.Thread(target=call, args=(credential,))
                    for credential in (FIRST_WORKSPACE, SECOND_WORKSPACE)
                ]
                driver.title_failure = RuntimeError("private engine failure")
                for thread in threads:
                    thread.start()
                for thread in threads:
                    thread.join(10)
                self.wait_until(lambda: self.status(root) == "running")

        self.assertEqual(2, len(results))
        self.assertEqual(1, len(driver.recover_calls))


class FailFastTests(_SupervisionTestCase):
    def test_requests_fail_fast_with_retry_guidance_while_the_browser_is_failed(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        driver.recover_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ):
                crashed = self.request(root, FIRST_WORKSPACE, "page.get_title")
                state = self.status(root)
                started = time.monotonic()
                unavailable = self.request(root, FIRST_WORKSPACE, "page.get_title")
                elapsed = time.monotonic() - started

        self.assertEqual("browser_crashed", self.error_code(crashed))
        self.assertEqual("failed", state)
        self.assertEqual("browser_unavailable", self.error_code(unavailable))
        self.assertRegex(self.error_detail(unavailable), r"retry in about \d+ seconds")
        self.assertLess(elapsed, 1.0)

    def test_requests_fail_fast_while_a_restart_is_in_progress(self) -> None:
        driver = _FailingDriver()
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        driver.recover_gate = _DriverGate()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ):
                trigger = threading.Thread(
                    target=lambda: self.request(root, FIRST_WORKSPACE, "page.get_title")
                )
                trigger.start()
                self.assertTrue(driver.recover_gate.entered.wait(5))
                state = self.status(root)
                unavailable = self.request(root, SECOND_WORKSPACE, "page.get_title")
                driver.recover_gate.release()
                trigger.join(10)
                self.wait_until(lambda: self.status(root) == "running")

        self.assertEqual("recovering", state)
        self.assertEqual("browser_unavailable", self.error_code(unavailable))

    def test_a_stopped_browser_still_reports_not_running(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=FIRST_RESTART_ONLY)
            ):
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                stopped = self.request(root, FIRST_WORKSPACE, "page.get_title")

        self.assertEqual("not_running", self.error_code(stopped))


class BackoffTests(_SupervisionTestCase):
    def crash_via_request(self, root: Path, driver: _FailingDriver) -> str:
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        return self.error_code(self.request(root, FIRST_WORKSPACE, "page.get_title"))

    def test_failed_restarts_back_off_exponentially_up_to_the_cap_and_keep_retrying(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.recover_failures = 6
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                self.assertEqual(
                    "browser_crashed", self.crash_via_request(root, driver)
                )
                self.assertEqual(1, len(driver.recover_calls))
                self.assertEqual("failed", self.status(root))
                unavailable = self.request(root, FIRST_WORKSPACE, "page.get_title")

                schedule = [2.0, 6.0, 14.0, 22.0, 30.0]
                attempts = 1
                for index, when in enumerate(schedule):
                    self.advance(running, clock, when - 0.1)
                    self.assertEqual(attempts, len(driver.recover_calls), when)
                    self.advance(running, clock, when)
                    attempts += 1
                    self.wait_until(
                        lambda attempts=attempts: len(driver.recover_calls) >= attempts
                    )
                    if index < len(schedule) - 1:
                        self.wait_until(
                            lambda: running.broker._next_restart_at > clock.now
                        )
                self.advance(running, clock, 38.0)
                self.wait_until(lambda: self.status(root) == "running")

        self.assertEqual("browser_unavailable", self.error_code(unavailable))
        self.assertIn("retry in about 7 seconds", self.error_detail(unavailable))
        self.assertEqual(7, len(driver.recover_calls))

    def test_a_restart_inside_the_stability_window_keeps_the_backoff_and_a_stable_one_resets_it(
        self,
    ) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                self.crash_via_request(root, driver)
                self.assertEqual("running", self.status(root))
                first_streak = running.broker._failure_streak

                self.advance(running, clock, 10.0)
                self.crash_via_request(root, driver)
                unstable_state = self.status(root)
                unstable_delay = running.broker._next_restart_at - clock.now
                self.advance(running, clock, 10.0 + unstable_delay)
                self.wait_until(lambda: self.status(root) == "running")

                self.advance(running, clock, 10.0 + unstable_delay + 100.0)
                self.crash_via_request(root, driver)
                stable_state = self.status(root)
                stable_streak = running.broker._failure_streak

        self.assertEqual(1, first_streak)
        self.assertEqual("failed", unstable_state)
        self.assertEqual(2.0, unstable_delay)
        self.assertEqual("running", stable_state)
        self.assertEqual(1, stable_streak)

    def test_the_watchdog_restarts_a_dead_idle_browser(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                generation = running.broker._browser_generation
                driver.crash()
                self.advance(running, clock, 15.0)
                self.wait_until(lambda: len(driver.recover_calls) == 1)
                self.wait_until(lambda: self.status(root) == "running")
                after = running.broker._browser_generation

        self.assertGreater(after, generation)

    def test_the_watchdog_leaves_a_healthy_idle_browser_alone(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                generation = running.broker._browser_generation
                self.advance(running, clock, 15.0)
                self.wait_until(lambda: driver.health_calls == 1)
                self.advance(running, clock, 30.0)
                self.wait_until(lambda: driver.health_calls == 2)
                after = running.broker._browser_generation

        self.assertEqual(generation, after)
        self.assertEqual([], driver.recover_calls)

    def test_an_unresponsive_probe_counts_as_a_failed_probe(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        driver.health_gate = _DriverGate()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                driver.title_failure = RuntimeError("private engine failure")
                results: list[dict[str, object]] = []
                caller = threading.Thread(
                    target=lambda: results.append(
                        self.request(root, FIRST_WORKSPACE, "page.get_title")
                    )
                )
                caller.start()
                self.assertTrue(driver.health_gate.entered.wait(5))
                self.advance(running, clock, 5.0)
                self.wait_until(lambda: len(driver.recover_calls) == 1)
                caller.join(10)

        self.assertEqual("browser_crashed", self.error_code(results[0]))


class OperatorControlTests(_SupervisionTestCase):
    def test_an_operator_stop_is_not_undone_by_supervision(self) -> None:
        driver = _FailingDriver()
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                self.advance(running, clock, 15.0)
                self.advance(running, clock, 1000.0)
                state = self.status(root)

        self.assertEqual("stopped", state)
        self.assertEqual([], driver.recover_calls)
        self.assertEqual(1, len(driver.start_calls))

    def test_an_operator_stop_of_a_failed_browser_cancels_the_pending_restart(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.recover_failures = 1
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                driver.title_failure = RuntimeError("private engine failure")
                driver.title_kills_browser = True
                self.request(root, FIRST_WORKSPACE, "page.get_title")
                failed = self.status(root)
                stop = self.request(root, ADMINISTRATOR, "admin.browser.stop")
                self.advance(running, clock, 1000.0)
                state = self.status(root)

        self.assertEqual("failed", failed)
        self.assertEqual("succeeded", stop["status"])
        self.assertEqual("stopped", state)
        self.assertEqual(1, len(driver.recover_calls))

    def test_an_operator_start_resets_the_backoff_and_restarts_a_failed_browser(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.recover_failures = 2
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(root, driver, supervision=BACKOFF, clock=clock)
            ) as running:
                driver.title_failure = RuntimeError("private engine failure")
                driver.title_kills_browser = True
                self.request(root, FIRST_WORKSPACE, "page.get_title")
                self.advance(running, clock, 2.0)
                self.wait_until(lambda: len(driver.recover_calls) == 2)
                self.wait_until(lambda: self.status(root) == "failed")
                streak_before = running.broker._failure_streak
                start = self.request(root, ADMINISTRATOR, "admin.browser.start")
                state = self.status(root)
                streak_after = running.broker._failure_streak

        self.assertGreater(streak_before, 1)
        self.assertEqual("succeeded", start["status"])
        self.assertEqual("running", state)
        self.assertEqual(0, streak_after)


class JournalAccuracyTests(_SupervisionTestCase):
    def diagnostics(self, root: Path) -> list[tuple[str, str]]:
        history = cast(
            "Mapping[str, object]",
            self.request(root, ADMINISTRATOR, "admin.logs.list", {"full": True})[
                "result"
            ],
        )
        return [
            (record["diagnostic_stage"], record["sanitized_cause"])
            for record in cast("list[Mapping[str, str]]", history["records"])
            if record["event_type"] == "driver.failure"
        ]

    def event_types(self, root: Path) -> set[str]:
        history = cast(
            "Mapping[str, object]",
            self.request(root, ADMINISTRATOR, "admin.logs.list", {"full": True})[
                "result"
            ],
        )
        return {
            cast("str", record["event_type"])
            for record in cast("list[Mapping[str, object]]", history["records"])
        }

    def run_case(
        self, configure: Callable[[_FailingDriver], None], operation: str
    ) -> tuple[list[tuple[str, str]], set[str]]:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    supervision=FIRST_RESTART_ONLY,
                    journal_directory=root / "journal",
                )
            ):
                self.request(root, FIRST_WORKSPACE, "page.snapshot")
                configure(driver)
                arguments: dict[str, object] = {}
                if operation == "page.open":
                    arguments = {"url": "http://127.0.0.1:1/"}
                elif operation == "page.select":
                    arguments = {"ref": "@e1", "value": "x"}
                elif operation == "page.click":
                    arguments = {"ref": "@e1"}
                self.request(root, FIRST_WORKSPACE, operation, arguments)
                return self.diagnostics(root), self.event_types(root)

    def test_navigation_failure_is_recorded_as_navigation_not_transport(self) -> None:
        def configure(driver: _FailingDriver) -> None:
            driver.navigation_error = navigation_failure(
                NavigationFailureReason.NAME_NOT_RESOLVED
            )

        diagnostics, events = self.run_case(configure, "page.open")

        self.assertEqual([("navigation", "navigation_failure")], diagnostics)
        self.assertNotIn("browser.failed", events)

    def test_invalid_target_is_recorded_as_target_validation(self) -> None:
        def configure(driver: _FailingDriver) -> None:
            driver.select_error = invalid_target("select requires a native element")

        diagnostics, events = self.run_case(configure, "page.select")

        self.assertEqual([("target_validation", "invalid_target")], diagnostics)
        self.assertNotIn("browser.failed", events)

    def test_deadline_expiry_is_recorded_as_a_deadline(self) -> None:
        def configure(driver: _FailingDriver) -> None:
            driver.title_failure = DeadlineExpired()

        diagnostics, events = self.run_case(configure, "page.get_title")

        self.assertEqual([("deadline", "deadline_expired")], diagnostics)
        self.assertNotIn("browser.failed", events)

    def test_an_engine_error_with_a_live_browser_is_a_page_failure(self) -> None:
        def configure(driver: _FailingDriver) -> None:
            driver.title_failure = RuntimeError("private engine failure")

        diagnostics, events = self.run_case(configure, "page.get_title")

        self.assertEqual([("transport", "engine_page_failure")], diagnostics)
        self.assertNotIn("browser.failed", events)

    def test_a_dead_browser_is_recorded_as_transport_loss_and_a_failed_transition(
        self,
    ) -> None:
        def configure(driver: _FailingDriver) -> None:
            driver.title_failure = RuntimeError("private engine failure")
            driver.title_kills_browser = True

        diagnostics, events = self.run_case(configure, "page.get_title")

        self.assertEqual([("transport", "engine_transport_failure")], diagnostics)
        self.assertTrue({"browser.failed", "browser.recovered"} <= events, events)


if __name__ == "__main__":
    unittest.main()
