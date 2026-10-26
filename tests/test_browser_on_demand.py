from __future__ import annotations

import tempfile
import threading
import time
import unittest
from pathlib import Path

from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    _DriverGate,
)
from tests.test_browser_supervision import ADMINISTRATOR, _SupervisionTestCase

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
                before = self.status(root)
                result = self.request(root, FIRST_SESSION, "page.get_url")
                after = self.status(root)

        self.assertEqual("stopped_idle", before)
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
                self.assertTrue(driver.start_gate.entered.wait(5))
                threads[1].start()
                time.sleep(0.2)
                driver.start_gate.release()
                for thread in threads:
                    thread.join(5)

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
                self.wait_until(lambda: self.status(root) == "running")
                later = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("failed", slow["status"])
        self.assertEqual("wait_timeout", self.error_code(slow))
        self.assertEqual("succeeded", later["status"])
        self.assertEqual([None], driver.start_calls)

    def test_an_operator_stop_is_never_undone_by_agent_commands(self) -> None:
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                self.request(root, FIRST_SESSION, "page.get_url")
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                refused = [
                    self.request(root, session, "page.get_url")
                    for session in (FIRST_SESSION, SECOND_SESSION, FIRST_SESSION)
                ]
                held = self.status(root)
                self.request(root, ADMINISTRATOR, "admin.browser.start")
                resumed = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("stopped_by_operator", held)
        self.assertEqual(["not_running"] * 3, [self.error_code(r) for r in refused])
        self.assertEqual("succeeded", resumed["status"])
        self.assertEqual([None, None], driver.start_calls)

    def test_a_broker_restart_clears_an_operator_stop(self) -> None:
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                refused = self.request(root, FIRST_SESSION, "page.get_url")
            with self.stopped_broker(root, driver):
                served = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("not_running", self.error_code(refused))
        self.assertEqual("succeeded", served["status"])

    def test_a_failed_on_demand_start_returns_restart_guidance(self) -> None:
        driver = FakeDriver("https://example.test/")
        driver.start_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                failed = self.request(root, FIRST_SESSION, "page.get_url")
                state = self.status(root)

        self.assertEqual("browser_unavailable", self.error_code(failed))
        self.assertEqual("failed", state)

    def test_operator_commands_do_not_start_the_browser(self) -> None:
        driver = FakeDriver("https://example.test/")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.stopped_broker(root, driver):
                listing = self.request(root, ADMINISTRATOR, "admin.tab.list")
                state = self.status(root)

        self.assertEqual("not_running", self.error_code(listing))
        self.assertEqual("stopped_idle", state)
        self.assertEqual([], driver.start_calls)


if __name__ == "__main__":
    unittest.main()
