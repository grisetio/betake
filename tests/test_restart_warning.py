from __future__ import annotations

import json
import tempfile
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta, timezone
from pathlib import Path
from typing import cast

from live_web.protocol import STABLE_WARNING_CODES
from tests.broker_test_support import (
    FIRST_RESTART_ONLY,
    RunningBroker,
    run_cli,
)
from tests.test_browser_supervision import (
    ADMINISTRATOR,
    FIRST_SESSION,
    SECOND_SESSION,
    _FailingDriver,
    _SupervisionTestCase,
)

RESTARTED_AT = datetime(2026, 10, 25, 12, 0, 0, tzinfo=UTC)
WARNING_KEYS = {"code", "detail", "restarted_at", "lost_tab_ids", "tab_id"}


def warnings_of(response: Mapping[str, object]) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", response.get("warnings", []))


class RestartWarningTests(_SupervisionTestCase):
    def wall_clock(self) -> datetime:
        return RESTARTED_AT.astimezone(timezone(timedelta(hours=2)))

    def running(self, root: Path, driver: _FailingDriver) -> RunningBroker:
        return RunningBroker(
            self.broker(
                root, driver, supervision=FIRST_RESTART_ONLY, wall_clock=self.wall_clock
            )
        )

    def crash_and_recover(self, root: Path, driver: _FailingDriver) -> None:
        driver.title_failure = RuntimeError("private engine failure")
        driver.title_kills_browser = True
        failed = self.request(root, FIRST_SESSION, "page.get_title")
        self.assertEqual("browser_crashed", self.error_code(failed))
        self.wait_until(lambda: self.status(root) == "running")

    def open_sessions(self, root: Path) -> None:
        for session in (FIRST_SESSION, SECOND_SESSION):
            opened = self.request(root, session, "tab.list")
            self.assertEqual([], warnings_of(opened))

    def restart_by_operator(self, root: Path) -> None:
        self.request(root, ADMINISTRATOR, "admin.browser.stop")
        started = self.request(root, ADMINISTRATOR, "admin.browser.start")
        self.assertEqual("succeeded", started["status"])

    def test_the_first_browser_start_carries_no_restart_warning(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                first = self.request(root, FIRST_SESSION, "tab.list")
                second = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual([], warnings_of(first))
        self.assertEqual([], warnings_of(second))

    def test_automatic_recovery_warns_the_idle_session_on_its_first_response(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                self.request(root, FIRST_SESSION, "tab.new")
                self.crash_and_recover(root, driver)
                idle = self.request(root, SECOND_SESSION, "tab.list")
                repeat = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual("succeeded", idle["status"])
        (warning,) = warnings_of(idle)
        self.assertEqual("browser_restarted", warning["code"])
        self.assertEqual(["tab-2"], warning["lost_tab_ids"])
        self.assertEqual("tab-5", warning["tab_id"])
        self.assertEqual("2026-10-25T12:00:00Z", warning["restarted_at"])
        self.assertEqual(
            "the browser restarted at 2026-10-25T12:00:00Z; every earlier ref is "
            "invalid; lost tabs: tab-2; the session now has tab tab-5; "
            "tab IDs may be reused",
            warning["detail"],
        )
        self.assertEqual([], warnings_of(repeat))

    def test_the_session_that_triggered_recovery_lists_every_tab_it_lost(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                self.request(root, FIRST_SESSION, "tab.new")
                self.crash_and_recover(root, driver)
                next_response = self.request(root, FIRST_SESSION, "tab.list")
                again = self.request(root, FIRST_SESSION, "tab.list")

        (warning,) = warnings_of(next_response)
        self.assertEqual(["tab-1", "tab-3"], warning["lost_tab_ids"])
        self.assertEqual("tab-4", warning["tab_id"])
        self.assertEqual([], warnings_of(again))

    def test_an_operator_stop_then_start_warns_every_session(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                self.restart_by_operator(root)
                first = self.request(root, FIRST_SESSION, "tab.list")
                second = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual(
            [("browser_restarted", ["tab-1"], "tab-3")],
            [(w["code"], w["lost_tab_ids"], w["tab_id"]) for w in warnings_of(first)],
        )
        self.assertEqual(
            [("browser_restarted", ["tab-2"], "tab-4")],
            [(w["code"], w["lost_tab_ids"], w["tab_id"]) for w in warnings_of(second)],
        )

    def test_repeated_restarts_before_the_next_request_collapse_into_one_warning(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                self.restart_by_operator(root)
                self.restart_by_operator(root)
                self.restart_by_operator(root)
                idle = self.request(root, SECOND_SESSION, "tab.list")
                repeat = self.request(root, SECOND_SESSION, "tab.list")

        (warning,) = warnings_of(idle)
        self.assertEqual(["tab-2", "tab-4", "tab-6"], warning["lost_tab_ids"])
        self.assertEqual("tab-8", warning["tab_id"])
        self.assertEqual([], warnings_of(repeat))

    def test_a_restart_after_a_delivered_warning_warns_again(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                self.restart_by_operator(root)
                first = self.request(root, SECOND_SESSION, "tab.list")
                self.restart_by_operator(root)
                second = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual(["tab-2"], warnings_of(first)[0]["lost_tab_ids"])
        self.assertEqual(["tab-4"], warnings_of(second)[0]["lost_tab_ids"])
        self.assertEqual("tab-6", warnings_of(second)[0]["tab_id"])

    def test_a_failed_restart_attempt_does_not_warn_until_a_restart_succeeds(
        self,
    ) -> None:
        driver = _FailingDriver()
        driver.recover_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.open_sessions(root)
                driver.title_failure = RuntimeError("private engine failure")
                driver.title_kills_browser = True
                self.request(root, FIRST_SESSION, "page.get_title")
                self.assertEqual("failed", self.status(root))
                unavailable = self.request(root, SECOND_SESSION, "tab.list")
                started = self.request(root, ADMINISTRATOR, "admin.browser.start")
                recovered = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual("browser_unavailable", self.error_code(unavailable))
        self.assertEqual([], warnings_of(unavailable))
        self.assertEqual("succeeded", started["status"])
        (warning,) = warnings_of(recovered)
        self.assertEqual(["tab-2"], warning["lost_tab_ids"])

    def test_the_warning_carries_no_url_title_or_page_data(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver):
                self.request(
                    root,
                    SECOND_SESSION,
                    "page.open",
                    {"url": "https://private.example/account?token=secret"},
                )
                self.restart_by_operator(root)
                response = self.request(root, SECOND_SESSION, "tab.list")

        (warning,) = warnings_of(response)
        self.assertEqual(WARNING_KEYS, set(warning))
        self.assertIn(cast("str", warning["code"]), STABLE_WARNING_CODES)
        serialized = json.dumps(warning)
        for forbidden in ("private.example", "secret", "Final title", "http"):
            self.assertNotIn(forbidden, serialized)


class RestartWarningCliTests(_SupervisionTestCase):
    def test_the_cli_prints_the_warning_with_a_recovery_hint_and_json_keeps_it(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    supervision=FIRST_RESTART_ONLY,
                    wall_clock=lambda: RESTARTED_AT,
                )
            ):
                before = run_cli(root, ["get", "url"], session=FIRST_SESSION)
                self.request(root, SECOND_SESSION, "tab.list")
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                self.request(root, ADMINISTRATOR, "admin.browser.start")
                plain = run_cli(root, ["get", "url"], session=FIRST_SESSION)
                plain_again = run_cli(
                    root, ["get", "url"], session=FIRST_SESSION
                )
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                self.request(root, ADMINISTRATOR, "admin.browser.start")
                structured = run_cli(
                    root, ["get", "url", "--json"], session=FIRST_SESSION
                )

        self.assertEqual("", before.stderr)
        self.assertEqual(0, plain.returncode)
        self.assertEqual(
            "browser_restarted: the browser restarted at 2026-10-25T12:00:00Z; "
            "every earlier ref is invalid; lost tabs: tab-1; the session now "
            "has tab tab-3; tab IDs may be reused\n"
            "Try:\n"
            "  live-web get url\n"
            "  live-web snapshot\n",
            plain.stderr,
        )
        self.assertEqual("", plain_again.stderr)
        document = json.loads(structured.stdout)
        self.assertEqual(
            [("browser_restarted", ["tab-3"], "tab-5")],
            [(w["code"], w["lost_tab_ids"], w["tab_id"]) for w in document["warnings"]],
        )
        self.assertEqual("", structured.stderr)


if __name__ == "__main__":
    unittest.main()
