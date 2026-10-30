from __future__ import annotations

import errno
import json
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from live_web.protocol.errors import BROWSER_CRASHED, ProtocolError
from live_web.supervision import SupervisionPolicy
from tests.broker_test_support import FakeDriver, RunningBroker
from tests.test_browser_supervision import (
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
    def launch_failures(self) -> int:
        failure = self.built._launch_failure
        return 0 if failure is None else failure.consecutive_failures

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
        running: RunningBroker,
        clock: _ManualClock,
        wall_clock: _SteppingWallClock,
        when: float,
        expected_failures: int,
    ) -> None:
        wall_clock.step(when - clock.now)
        self.advance(running, clock, when)
        self.wait_until(lambda: self.launch_failures() == expected_failures)
        self.wait_until(lambda: self.status() == "failed")

    def test_agents_get_retry_guidance_before_the_limit_and_cannot_start_after(
        self,
    ) -> None:
        driver = _UnlaunchableDriver(failures=3)
        clock = _ManualClock()
        wall_clock = _SteppingWallClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.failing_broker(root, driver, clock, wall_clock) as running:
                first = self.request(root, SESSION, "page.get_url")
                self.restart_failed(running, clock, wall_clock, 2.0, 2)
                second = self.request(root, SESSION, "page.get_url")
                self.restart_failed(running, clock, wall_clock, 6.0, 3)
                blocked = self.request(root, SESSION, "page.get_url")
                self.advance(running, clock, 14.0)
                self.wait_until(lambda: self.status() == "running")
                served = self.request(root, SESSION, "page.get_url")

        for response in (first, second):
            self.assertEqual("browser_unavailable", self.error_code(response))
            self.assertRegex(self.error_detail(response), r"retry in about \d+ seconds")
        self.assertEqual("browser_cannot_start", self.error_code(blocked))
        self.assertEqual(
            "the browser cannot start (read_only_filesystem, 3 failed launches); "
            "the user must fix this computer before browsing works",
            self.error_detail(blocked),
        )
        self.assertNotIn("retry", self.error_detail(blocked))
        self.assertEqual("succeeded", served["status"])
        self.assertNotIn(PRIVATE_PATH, json.dumps(blocked))
        self.assertNotIn("Read-only file system", json.dumps(blocked))

    def test_a_launch_that_fails_again_after_a_stop_keeps_counting(self) -> None:
        driver = _UnlaunchableDriver(failures=3)
        clock = _ManualClock()
        wall_clock = _SteppingWallClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.failing_broker(root, driver, clock, wall_clock) as running:
                first = self.request(root, SESSION, "page.get_url")
                running.stop_browser()
                second = self.request(root, SESSION, "page.get_url")
                with self.assertRaises(ProtocolError):
                    running.launch_browser()
                blocked = self.request(root, SESSION, "page.get_url")
                running.launch_browser()
                served = self.request(root, SESSION, "page.get_url")

        self.assertEqual("browser_unavailable", self.error_code(first))
        self.assertEqual("browser_unavailable", self.error_code(second))
        self.assertEqual("browser_cannot_start", self.error_code(blocked))
        self.assertIn("3 failed launches", self.error_detail(blocked))
        self.assertEqual("succeeded", served["status"])


if __name__ == "__main__":
    unittest.main()
