from __future__ import annotations

import tempfile
import threading
import time
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime
from pathlib import Path
from typing import cast

from live_web.registry import SESSION_FORGET_SECONDS, SESSION_TABS_RECLAIM_SECONDS
from live_web.session import session_identity
from tests.broker_test_support import FakeDriver, RunningBroker
from tests.test_browser_on_demand import WATCHED
from tests.test_browser_supervision import (
    ADMINISTRATOR,
    FIRST_SESSION,
    SECOND_SESSION,
    _ManualClock,
    _SupervisionTestCase,
)

RECLAIM = float(SESSION_TABS_RECLAIM_SECONDS)
FORGET = float(SESSION_FORGET_SECONDS)
RECLAIMED_AT = datetime(2026, 10, 25, 12, 0, 0, tzinfo=UTC)
WARNING_KEYS = {"code", "detail", "reclaimed_at", "tab_ids"}
SITES = tuple(f"https://site{number}.test/" for number in range(1, 10))
FIRST_ID = session_identity(FIRST_SESSION).workspace_id


def warnings_of(response: Mapping[str, object]) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", response.get("warnings", []))


def codes_of(response: Mapping[str, object]) -> list[object]:
    return [warning["code"] for warning in warnings_of(response)]


class SessionReclaimTests(_SupervisionTestCase):
    def running(
        self, root: Path, driver: FakeDriver, clock: _ManualClock
    ) -> RunningBroker:
        return RunningBroker(
            self.broker(
                root,
                driver,
                supervision=WATCHED,
                clock=clock,
                wall_clock=lambda: RECLAIMED_AT,
            ),
            start_browser=False,
        )

    def open_site(self, root: Path, session: str, url: str, *, new: bool) -> None:
        operation = "tab.new" if new else "page.open"
        self.assertEqual(
            "succeeded", self.request(root, session, operation, {"url": url})["status"]
        )

    def open_tabs(self, driver: FakeDriver) -> set[str]:
        return set(driver.tabs)

    def tabs(self, root: Path, session: str) -> list[dict[str, object]]:
        result = cast(
            "Mapping[str, object]", self.request(root, session, "tab.list")["result"]
        )
        return cast("list[dict[str, object]]", result["tabs"])

    def known_sessions(self, running: RunningBroker) -> tuple[str, ...]:
        return running.broker._session_activity.sessions()

    def settle(self) -> None:
        time.sleep(0.2)

    def advance_keeping_the_browser_up(
        self, running: RunningBroker, clock: _ManualClock, root: Path, until: float
    ) -> None:
        while True:
            self.request(root, SECOND_SESSION, "page.get_url")
            if until < clock.now + RECLAIM:
                break
            self.advance(running, clock, clock.now + RECLAIM - 1)
        self.advance(running, clock, until)

    def test_tabs_are_reclaimed_at_thirty_idle_minutes_and_not_before(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.open_site(root, FIRST_SESSION, SITES[1], new=True)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM - 1)
                before = self.open_tabs(driver)
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-3"})
                state = self.status(root)

        self.assertEqual(30 * 60, SESSION_TABS_RECLAIM_SECONDS)
        self.assertEqual({"tab-1", "tab-2", "tab-3"}, before)
        self.assertEqual("running", state)

    def test_any_session_request_resets_the_idle_time(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, 1000.0)
                self.request(root, FIRST_SESSION, "request.status", {"request_id": "x"})
                self.advance_keeping_the_browser_up(
                    running, clock, root, 1000.0 + RECLAIM - 1
                )
                before = self.open_tabs(driver)
                self.advance_keeping_the_browser_up(
                    running, clock, root, 1000.0 + RECLAIM
                )
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})

        self.assertEqual({"tab-1", "tab-2"}, before)

    def test_operator_requests_do_not_count_as_session_activity(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, 1000.0)
                self.request(root, ADMINISTRATOR, "admin.tab.list")
                self.request(root, ADMINISTRATOR, "admin.status")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})

    def test_a_request_in_flight_blocks_reclamation(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        results: dict[str, dict[str, object]] = {}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, SECOND_SESSION, "tab.list")
                driver.block_navigation = True

                def slow() -> None:
                    results["slow"] = self.request(
                        root,
                        FIRST_SESSION,
                        "page.open",
                        {
                            "url": SITES[2],
                            "timeout_ms": 86_400_000,
                            "queue_timeout_ms": 86_400_000,
                        },
                    )

                thread = threading.Thread(target=slow)
                thread.start()
                self.assertTrue(driver.navigation_started.wait(5))
                self.advance(running, clock, 2 * RECLAIM)
                self.settle()
                during = self.open_tabs(driver)
                driver.navigation_release.set()
                thread.join(5)
                self.advance_keeping_the_browser_up(
                    running, clock, root, 3 * RECLAIM - 1
                )
                after_request = self.open_tabs(driver)
                self.advance_keeping_the_browser_up(running, clock, root, 3 * RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})

        self.assertEqual("succeeded", results["slow"]["status"])
        self.assertEqual({"tab-1"}, during)
        self.assertEqual({"tab-1", "tab-2"}, after_request)

    def test_a_takeover_blocks_reclamation_until_it_is_released(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(
                    root, ADMINISTRATOR, "admin.login", {"url": "https://login.test/"}
                )
                self.advance(running, clock, 2 * RECLAIM)
                self.settle()
                during = self.open_tabs(driver)
                self.request(root, ADMINISTRATOR, "admin.takeover.release")
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})
                continued = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual({"tab-1", "tab-2"}, during)
        self.assertEqual(["tabs_reclaimed"], codes_of(continued))

    def test_the_next_request_continues_the_session_with_one_warning(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.open_site(root, FIRST_SESSION, SITES[1], new=True)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-3"})
                navigations = len(driver.navigation_calls)
                listed = self.request(root, FIRST_SESSION, "tab.list")
                after_listing = len(driver.navigation_calls)
                reopened = self.request(root, FIRST_SESSION, "page.get_url")
                repeat = self.request(root, FIRST_SESSION, "tab.list")
                open_now = self.open_tabs(driver)
                tabs = cast("list[dict[str, object]]", repeat["result"]["tabs"])  # type: ignore[index]
                relisted = [
                    (tab["tab_id"], tab["url"], tab.get("loaded", True)) for tab in tabs
                ]
                reopened_to = driver.navigation_calls[-1][:2]

        (warning,) = warnings_of(listed)
        self.assertEqual(WARNING_KEYS, set(warning))
        self.assertEqual("tabs_reclaimed", warning["code"])
        self.assertEqual("2026-10-25T12:00:00Z", warning["reclaimed_at"])
        self.assertEqual(["tab-1", "tab-2"], warning["tab_ids"])
        self.assertEqual(
            "this session was idle and its tabs were closed at 2026-10-25T12:00:00Z "
            "to free browser memory; its earlier refs are gone; its tabs reopen at "
            "their last URL when used: tab-1, tab-2",
            warning["detail"],
        )
        self.assertEqual(navigations, after_listing)
        self.assertEqual(("tab-2", SITES[1] + "/final"), reopened_to)
        self.assertEqual([], warnings_of(reopened))
        self.assertEqual([], warnings_of(repeat))
        self.assertEqual({"tab-2", "tab-3"}, open_now)
        self.assertEqual(
            [
                ("tab-1", SITES[0] + "/final", False),
                ("tab-2", SITES[1] + "/final/final", True),
            ],
            relisted,
        )

    def test_a_browser_restart_as_well_leaves_only_the_restart_notice(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                self.request(root, ADMINISTRATOR, "admin.browser.start")
                continued = self.request(root, FIRST_SESSION, "page.get_url")
                after = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual(["browser_restarted"], codes_of(continued))
        self.assertEqual([], warnings_of(after))

    def test_reclamation_is_a_no_op_while_the_browser_is_stopped(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, ADMINISTRATOR, "admin.browser.stop")
                closed_before = list(driver.closed_tabs)
                self.advance(running, clock, 2 * RECLAIM)
                self.settle()
                closed_after = list(driver.closed_tabs)
                self.request(root, ADMINISTRATOR, "admin.browser.start")
                continued = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual(closed_before, closed_after)
        self.assertEqual(["browser_restarted"], codes_of(continued))

    def test_other_sessions_tabs_are_untouched(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.open_site(root, SECOND_SESSION, SITES[1], new=False)
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})
                second = self.request(root, SECOND_SESSION, "tab.list")

        self.assertEqual([], warnings_of(second))
        (tab,) = cast("list[dict[str, object]]", second["result"]["tabs"])  # type: ignore[index]
        self.assertEqual("tab-2", tab["tab_id"])
        self.assertNotIn("loaded", tab)

    def test_a_session_is_forgotten_after_twenty_four_idle_hours(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, FORGET - 1)
                self.settle()
                known_before = FIRST_ID in self.known_sessions(running)
                self.advance_keeping_the_browser_up(running, clock, root, FORGET)
                self.wait_until(lambda: FIRST_ID not in self.known_sessions(running))
                fresh = self.request(root, FIRST_SESSION, "tab.list")

        self.assertEqual(24 * 60 * 60, SESSION_FORGET_SECONDS)
        self.assertTrue(known_before)
        self.assertNotIn("warnings", fresh)
        self.assertEqual(
            [("tab-3", "about:blank")],
            [
                (tab["tab_id"], tab["url"])
                for tab in cast("list[dict[str, object]]", fresh["result"]["tabs"])  # type: ignore[index]
            ],
        )

    def test_a_session_is_forgotten_while_the_browser_is_stopped(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.advance(running, clock, RECLAIM)
                self.wait_until(lambda: self.status(root) == "stopped_idle")
                self.advance(running, clock, FORGET - 1)
                self.settle()
                known_before = FIRST_ID in self.known_sessions(running)
                self.advance(running, clock, FORGET)
                self.wait_until(lambda: FIRST_ID not in self.known_sessions(running))
                fresh = self.request(root, FIRST_SESSION, "tab.list")

        self.assertTrue(known_before)
        self.assertNotIn("warnings", fresh)
        self.assertEqual(
            [("tab-2", "about:blank")],
            [
                (tab["tab_id"], tab["url"])
                for tab in cast("list[dict[str, object]]", fresh["result"]["tabs"])  # type: ignore[index]
            ],
        )

    def test_forgetting_removes_every_kind_of_per_session_state(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                broker = running.broker
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                self.request(root, FIRST_SESSION, "request.status", {"request_id": "x"})
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-2"})

                def held() -> tuple[bool, ...]:
                    return (
                        FIRST_ID in broker._workspace_warnings,
                        FIRST_ID in broker._sessions,
                        FIRST_ID in broker._workspace_command_locks,
                        any(key[0] == FIRST_ID for key in broker._request_statuses),
                        any(
                            key[0] == f"session:{FIRST_ID}" for key in broker._requests
                        ),
                        FIRST_ID in broker._tabs._workspace_tab_ids,
                    )

                held_before = held()
                self.advance_keeping_the_browser_up(running, clock, root, FORGET)
                self.wait_until(lambda: FIRST_ID not in self.known_sessions(running))
                held_after = held()
                second_kept = session_identity(SECOND_SESSION).workspace_id in (
                    self.known_sessions(running)
                )

        self.assertEqual((True,) * 6, held_before)
        self.assertEqual((False,) * 6, held_after)
        self.assertTrue(second_kept)

    def test_a_session_holds_at_most_eight_tabs_across_reclamation(self) -> None:
        driver = FakeDriver("https://example.test/")
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver, clock) as running:
                self.open_site(root, FIRST_SESSION, SITES[0], new=False)
                for site in SITES[1:8]:
                    self.open_site(root, FIRST_SESSION, site, new=True)
                full = self.request(root, FIRST_SESSION, "tab.new", {"url": SITES[8]})
                self.request(root, SECOND_SESSION, "tab.list")
                self.advance_keeping_the_browser_up(running, clock, root, RECLAIM)
                self.wait_until(lambda: self.open_tabs(driver) == {"tab-9"})
                reclaimed_full = self.request(
                    root, FIRST_SESSION, "tab.new", {"url": SITES[8]}
                )
                listed = self.tabs(root, FIRST_SESSION)

        self.assertEqual("tab_limit_reached", self.error_code(full))
        self.assertEqual("tab_limit_reached", self.error_code(reclaimed_full))
        self.assertEqual(
            [f"tab-{number}" for number in range(1, 9)],
            [tab["tab_id"] for tab in listed],
        )


if __name__ == "__main__":
    unittest.main()
