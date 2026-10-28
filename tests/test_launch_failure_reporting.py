from __future__ import annotations

import errno
import json
import tempfile
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import cast

from live_web.protocol.errors import BROWSER_CRASHED, ProtocolError
from live_web.supervision import SupervisionPolicy
from tests.broker_test_support import FakeDriver, RunningBroker
from tests.test_browser_supervision import (
    ADMINISTRATOR,
    _ManualClock,
    _SupervisionTestCase,
)

SESSION = "launch-failure-session"
PRIVATE_PATH = "/home/someone/.local/share/live-web/profile/fingerprint-model"
LAUNCH_FAILURE_POLICY = SupervisionPolicy(
    initial_delay=0.0,
    backoff_base=2.0,
    backoff_factor=2.0,
    backoff_cap=8.0,
    stable_after=100.0,
    watchdog_interval=3600.0,
    restart_hint=5.0,
    probe_attempts=1,
    launch_failure_limit=3,
)
LAUNCH_FIELDS = ("launch_failure_cause", "launch_failed_at", "launch_failures")


class _UnlaunchableDriver(FakeDriver):
    def __init__(self, failures: int) -> None:
        super().__init__("https://example.test/")
        self.failures = failures

    def _raise_read_only(self) -> None:
        self.failures -= 1
        try:
            raise OSError(errno.EROFS, "Read-only file system", PRIVATE_PATH)
        except OSError as error:
            raise ProtocolError(
                BROWSER_CRASHED, "the pinned browser failed to start"
            ) from error

    async def start(self) -> None:
        if self.failures:
            self.start_calls.append(None)
            self._raise_read_only()
        await super().start()

    async def recover(self) -> None:
        if self.failures:
            self.recover_calls.append(None)
            self._raise_read_only()
        await super().recover()


class _SteppingWallClock:
    def __init__(self) -> None:
        self.now = datetime(2026, 10, 26, 9, 14, 3, tzinfo=UTC)

    def __call__(self) -> datetime:
        return self.now

    def step(self, seconds: float) -> None:
        self.now += timedelta(seconds=seconds)


class LaunchFailureReportingTests(_SupervisionTestCase):
    def full_status(self, root: Path) -> Mapping[str, object]:
        return cast(
            "Mapping[str, object]",
            self.request(root, ADMINISTRATOR, "admin.status")["result"],
        )

    def launch_failures(self, root: Path) -> object:
        return self.full_status(root).get("launch_failures")

    def failing_broker(
        self,
        root: Path,
        driver: FakeDriver,
        clock: _ManualClock,
        wall_clock: _SteppingWallClock,
    ) -> RunningBroker:
        return RunningBroker(
            self.broker(
                root,
                driver,
                supervision=LAUNCH_FAILURE_POLICY,
                clock=clock,
                wall_clock=wall_clock,
            ),
            start_browser=False,
        )

    def restart_failed(
        self,
        root: Path,
        running: RunningBroker,
        clock: _ManualClock,
        wall_clock: _SteppingWallClock,
        when: float,
        expected_failures: int,
    ) -> None:
        wall_clock.step(when - clock.now)
        self.advance(running, clock, when)
        self.wait_until(lambda: self.launch_failures(root) == expected_failures)
        self.wait_until(lambda: self.status(root) == "failed")

    def test_status_reports_the_cause_time_and_count_until_a_launch_succeeds(
        self,
    ) -> None:
        driver = _UnlaunchableDriver(failures=3)
        clock = _ManualClock()
        wall_clock = _SteppingWallClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.failing_broker(root, driver, clock, wall_clock) as running:
                before = self.full_status(root)
                self.request(root, SESSION, "page.get_url")
                first = self.full_status(root)
                self.restart_failed(root, running, clock, wall_clock, 2.0, 2)
                second = self.full_status(root)
                wall_clock.step(4.0)
                self.advance(running, clock, 6.0)
                self.wait_until(lambda: self.launch_failures(root) == 3)
                self.advance(running, clock, 14.0)
                self.wait_until(lambda: self.status(root) == "running")
                recovered = self.full_status(root)

        self.assertEqual(
            {"broker_state": "running", "browser_state": "stopped_idle"}, before
        )
        self.assertEqual(
            {
                "broker_state": "running",
                "browser_state": "failed",
                "launch_failure_cause": "read_only_filesystem",
                "launch_failed_at": "2026-10-26T09:14:03Z",
                "launch_failures": 1,
            },
            first,
        )
        self.assertEqual("2026-10-26T09:14:05Z", second["launch_failed_at"])
        self.assertEqual(2, second["launch_failures"])
        self.assertEqual(
            {"broker_state": "running", "browser_state": "running"}, recovered
        )

    def test_agents_get_retry_guidance_before_the_limit_and_operator_needed_after(
        self,
    ) -> None:
        driver = _UnlaunchableDriver(failures=3)
        clock = _ManualClock()
        wall_clock = _SteppingWallClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.failing_broker(root, driver, clock, wall_clock) as running:
                first = self.request(root, SESSION, "page.get_url")
                self.restart_failed(root, running, clock, wall_clock, 2.0, 2)
                second = self.request(root, SESSION, "page.get_url")
                self.restart_failed(root, running, clock, wall_clock, 6.0, 3)
                blocked = self.request(root, SESSION, "page.get_url")
                status = self.full_status(root)
                self.advance(running, clock, 14.0)
                self.wait_until(lambda: self.status(root) == "running")
                served = self.request(root, SESSION, "page.get_url")

        for response in (first, second):
            self.assertEqual("browser_unavailable", self.error_code(response))
            self.assertRegex(self.error_detail(response), r"retry in about \d+ seconds")
        self.assertEqual("browser_cannot_start", self.error_code(blocked))
        self.assertEqual(
            "the browser cannot start (read_only_filesystem, 3 failed launches); "
            "ask the administrator to fix it",
            self.error_detail(blocked),
        )
        self.assertNotIn("retry", self.error_detail(blocked))
        self.assertEqual("succeeded", served["status"])
        for exposed in (json.dumps(status), json.dumps(blocked)):
            self.assertNotIn(PRIVATE_PATH, exposed)
            self.assertNotIn("Read-only file system", exposed)

    def test_an_operator_start_that_fails_again_keeps_counting(self) -> None:
        driver = _UnlaunchableDriver(failures=2)
        clock = _ManualClock()
        wall_clock = _SteppingWallClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.failing_broker(root, driver, clock, wall_clock):
                self.request(root, SESSION, "page.get_url")
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                stopped = self.full_status(root)
                refused = self.request(root, SESSION, "page.get_url")
                failed_start = self.request(root, ADMINISTRATOR, "admin.browser.start")
                after_start = self.full_status(root)
                started = self.request(root, ADMINISTRATOR, "admin.browser.start")
                running = self.full_status(root)

        self.assertEqual("stopped_by_operator", stopped["browser_state"])
        self.assertEqual(1, stopped["launch_failures"])
        self.assertEqual("not_running", self.error_code(refused))
        self.assertEqual("failed", failed_start["status"])
        self.assertEqual(2, after_start["launch_failures"])
        self.assertEqual("succeeded", started["status"])
        self.assertTrue(all(field not in running for field in LAUNCH_FIELDS))


if __name__ == "__main__":
    unittest.main()
