from __future__ import annotations

import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import cast

from betake.registry import BROWSER_IDLE_STOP_SECONDS
from betake.supervision import SupervisionPolicy
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_initial_tab,
    result_of,
)
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_browser_supervision import (
    _ManualClock,
    _SupervisionTestCase,
)

FIRST_SESSION = "on-demand-one"
SECOND_SESSION = "on-demand-two"


class OnDemandStartTests(_SupervisionTestCase):
    def stopped_broker(self, root: Path, driver: FakeDriver) -> RunningBroker:
        return RunningBroker(
            self.broker(root, driver, supervision=FIRST_RESTART_ONLY),
            start_browser=False,
        )

    def test_a_first_agent_command_starts_a_stopped_browser(self) -> None:
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                before = self.status()
                result = self.request(root, FIRST_SESSION, "page.get_url")
                after = self.status()

        self.assertEqual("stopped", before)
        self.assertEqual("succeeded", result["status"])
        self.assertEqual("running", after)
        self.assertEqual([None], driver.start_calls)

    def test_concurrent_first_commands_cause_one_launch(self) -> None:
        driver = FakeDriver("https://example.test/")
        driver.start_gate = _DriverGate()
        results: dict[str, dict[str, object]] = {}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):

                def command(session: str) -> None:
                    results[session] = self.request(root, session, "page.get_url")

                threads = [
                    threading.Thread(target=command, args=(session,))
                    for session in (FIRST_SESSION, SECOND_SESSION)
                ]
                threads[0].start()
                self.assertTrue(driver.start_gate.entered.wait(HANG_GUARD_SECONDS))
                threads[1].start()
                time.sleep(0.2)
                driver.start_gate.release()
                for thread in threads:
                    thread.join(HANG_GUARD_SECONDS)

        self.assertEqual(
            ["succeeded", "succeeded"],
            [results[session]["status"] for session in (FIRST_SESSION, SECOND_SESSION)],
        )
        self.assertEqual([None], driver.start_calls)

    def test_a_start_slower_than_the_deadline_fails_with_the_timeout_error(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        driver.start_gate = _DriverGate()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                slow = self.request(
                    root, FIRST_SESSION, "page.get_url", {"timeout_ms": 50}
                )
                driver.start_gate.release()
                self.wait_until(lambda: self.status() == "running")
                later = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("failed", slow["status"])
        self.assertEqual("wait_timeout", self.error_code(slow))
        self.assertEqual("succeeded", later["status"])
        self.assertEqual([None], driver.start_calls)

    def test_a_stopped_browser_starts_again_at_the_next_agent_command(self) -> None:
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.get_url")
                running.stop_browser()
                held = self.status()
                resumed = [
                    self.request(root, session, "page.get_url")
                    for session in (FIRST_SESSION, SECOND_SESSION)
                ]

        self.assertEqual("stopped", held)
        self.assertEqual(["succeeded"] * 2, [r["status"] for r in resumed])
        self.assertEqual([None, None], driver.start_calls)

    def test_a_failed_on_demand_start_returns_restart_guidance(self) -> None:
        driver = FakeDriver("https://example.test/")
        driver.start_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                failed = self.request(root, FIRST_SESSION, "page.get_url")
                state = self.status()

        self.assertEqual("browser_unavailable", self.error_code(failed))
        self.assertEqual("failed", state)


IDLE = float(BROWSER_IDLE_STOP_SECONDS)
HANDOFF_MS = 3_000
WATCHED = SupervisionPolicy(
    watchdog_interval=15.0,
    probe_attempts=1,
    backoff_base=3600.0,
    backoff_cap=3600.0,
)


class IdleStopTests(_SupervisionTestCase):
    def idle_broker(
        self, root: Path, driver: FakeDriver, clock: _ManualClock
    ) -> RunningBroker:
        return RunningBroker(
            self.broker(
                root,
                driver,
                supervision=WATCHED,
                clock=clock,
                serve_view_on_loopback=True,
            ),
            start_browser=False,
        )

    def test_the_browser_stops_after_thirty_idle_minutes(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                self.request(root, FIRST_SESSION, "page.get_url")
                self.advance(running, clock, IDLE - 1)
                before = self.status()
                self.advance(running, clock, IDLE)
                self.wait_until(lambda: self.status() == "stopped")

        self.assertEqual(30 * 60, BROWSER_IDLE_STOP_SECONDS)
        self.assertEqual("running", before)
        self.assertEqual([None], driver.stop_calls)

    def test_any_session_command_restarts_the_idle_clock(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                self.request(root, FIRST_SESSION, "page.get_url")
                self.advance(running, clock, 1000.0)
                self.request(root, SECOND_SESSION, "page.get_url")
                self.advance(running, clock, 1000.0 + IDLE - 1)
                before = self.status()
                self.advance(running, clock, 1000.0 + IDLE)
                self.wait_until(lambda: self.status() == "stopped")

        self.assertEqual("running", before)
        self.assertEqual([None], driver.stop_calls)

    def test_the_next_command_after_an_idle_stop_starts_the_browser_again(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                self.request(root, FIRST_SESSION, "tab.list")
                self.advance(running, clock, IDLE)
                self.wait_until(lambda: self.status() == "stopped")
                resumed = self.request(root, FIRST_SESSION, "tab.list")
                state = self.status()

        self.assertEqual("succeeded", resumed["status"])
        self.assertEqual("running", state)
        self.assertEqual([None, None], driver.start_calls)
        warnings = cast("list[Mapping[str, object]]", resumed["warnings"])
        self.assertEqual(["browser_restarted"], [item["code"] for item in warnings])
        self.assertEqual(["tab-1"], warnings[0]["tab_ids"])

    def test_the_next_command_after_an_idle_stop_reopens_the_tab_at_its_last_url(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                self.request(
                    root, FIRST_SESSION, "page.open", {"url": "https://example.test/a"}
                )
                opened = list(driver.navigation_calls)
                self.advance(running, clock, IDLE)
                self.wait_until(lambda: self.status() == "stopped")
                resumed = self.request(root, FIRST_SESSION, "page.get_url")
                tabs = self.request(root, FIRST_SESSION, "tab.list")

        self.assertEqual("succeeded", resumed["status"])
        self.assertEqual(
            [("tab-1", "https://example.test/a/final")],
            [
                (tab_id, url)
                for tab_id, url, _ in driver.navigation_calls[len(opened) :]
            ],
        )
        listed = cast("list[dict[str, object]]", result_of(tabs)["tabs"])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in listed])
        self.assertNotIn("loaded", listed[0])

    def test_a_stop_that_cannot_be_confirmed_is_a_failure_not_an_idle_stop(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        driver.stop_failures = 1
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                self.request(root, FIRST_SESSION, "page.get_url")
                self.advance(running, clock, IDLE)
                self.wait_until(lambda: self.status() == "failed")
                unavailable = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("browser_unavailable", self.error_code(unavailable))

    def test_an_open_handoff_keeps_the_browser_and_its_end_restarts_the_idle_clock(
        self,
    ) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.idle_broker(root, driver, clock) as running:
                open_initial_tab(root / "broker.sock", session=FIRST_SESSION)
                started = self.request(
                    root,
                    FIRST_SESSION,
                    "tab.handoff",
                    {"reason": "Sign in", "timeout_ms": HANDOFF_MS},
                )
                self.advance(running, clock, 2 * IDLE)
                self.wait_until(lambda: not self.built._handoffs)
                stops_while_handed_over = list(driver.stop_calls)
                idle_stop_at = self.built._idle_stop_at()
                self.advance(running, clock, 3 * IDLE)
                self.wait_until(lambda: self.status() == "stopped")

        self.assertEqual("succeeded", started["status"])
        self.assertEqual(([], 3 * IDLE), (stops_while_handed_over, idle_stop_at))
        self.assertEqual([None], driver.stop_calls)


if __name__ == "__main__":
    unittest.main()
