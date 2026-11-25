from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import cast

from betake.driver import NavigationFailureReason, navigation_failure
from tests.broker_test_support import FIRST_RESTART_ONLY, RunningBroker, result_of
from tests.hang_guard import HANG_GUARD_SECONDS
from tests.test_browser_supervision import (
    FIRST_SESSION,
    SECOND_SESSION,
    _FailingDriver,
    _snapshot_with_button,
    _SupervisionTestCase,
)

FIRST_URL = "https://example.test/first"
SECOND_URL = "https://second.test/page"
FIRST_FINAL = FIRST_URL + "/final"
SECOND_FINAL = SECOND_URL + "/final"


class TabRestoreTests(_SupervisionTestCase):
    def running(
        self, root: Path, driver: _FailingDriver, journal: Path | None = None
    ) -> RunningBroker:
        return RunningBroker(
            self.broker(
                root, driver, supervision=FIRST_RESTART_ONLY, journal_directory=journal
            )
        )

    def restart(self, running: RunningBroker) -> None:
        running.stop_browser()
        running.launch_browser()

    def tabs(self, root: Path, session: str = FIRST_SESSION) -> list[dict[str, object]]:
        result = cast(
            "Mapping[str, object]", self.request(root, session, "tab.list")["result"]
        )
        return cast("list[dict[str, object]]", result["tabs"])

    def emit_navigation(
        self, running: RunningBroker, driver: _FailingDriver, tab_id: str, url: str
    ) -> None:
        async def emit() -> None:
            driver.emit_navigation(tab_id, url)

        asyncio.run_coroutine_threadsafe(emit(), running.loop).result(
            HANG_GUARD_SECONDS
        )

    def test_using_a_tab_after_a_restart_reopens_it_at_its_last_url_with_its_id(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.restart(running)
                reopened = self.request(root, FIRST_SESSION, "page.get_url")
                tabs = self.tabs(root)
                open_tabs = set(driver.tabs)

        self.assertEqual("succeeded", reopened["status"])
        self.assertEqual(("tab-1", FIRST_FINAL), driver.navigation_calls[-1][:2])
        self.assertEqual(["tab-1"], [tab["tab_id"] for tab in tabs])
        self.assertEqual({"tab-1"}, open_tabs)
        self.assertNotIn("loaded", tabs[0])

    def test_tabs_the_session_does_not_use_stay_closed(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.request(root, FIRST_SESSION, "tab.new", {"url": SECOND_URL})
                self.restart(running)
                creations = driver.create_tab_calls
                listed = self.tabs(root)
                after_list = (driver.create_tab_calls, set(driver.tabs))
                self.request(root, FIRST_SESSION, "page.get_url")
                after_current = set(driver.tabs)
                navigations = list(driver.navigation_calls)
                self.request(root, FIRST_SESSION, "page.get_url", {"tab_id": "tab-1"})
                after_explicit = set(driver.tabs)

        self.assertEqual(
            [("tab-1", False, False), ("tab-2", True, False)],
            [
                (tab["tab_id"], tab["current"], tab.get("loaded", True))
                for tab in listed
            ],
        )
        self.assertEqual((creations, set()), after_list)
        self.assertEqual({"tab-2"}, after_current)
        self.assertEqual(("tab-2", SECOND_FINAL), navigations[-1][:2])
        self.assertEqual({"tab-1", "tab-2"}, after_explicit)
        self.assertEqual(("tab-1", FIRST_FINAL), driver.navigation_calls[-1][:2])

    def test_tab_list_marks_tabs_that_are_not_loaded(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                before = self.tabs(root)
                self.restart(running)
                after = self.tabs(root)

        self.assertNotIn("loaded", before[0])
        self.assertFalse(after[0]["loaded"])
        self.assertEqual(FIRST_FINAL, after[0]["url"])

    def test_refs_from_before_a_restart_fail_as_stale(self) -> None:
        driver = _FailingDriver()
        driver.page_snapshot = _snapshot_with_button()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.snapshot")
                self.restart(running)
                click = self.request(root, FIRST_SESSION, "page.click", {"ref": "@e1"})

        self.assertEqual("stale_ref", self.error_code(click))
        self.assertEqual([], driver.action_calls)

    def test_a_tab_follows_navigations_the_page_made_itself(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.emit_navigation(running, driver, "tab-1", SECOND_URL)
                self.restart(running)
                self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual(("tab-1", SECOND_URL), driver.navigation_calls[-1][:2])

    def test_blank_and_non_web_last_urls_reopen_as_blank_tabs(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.tabs(root)
                self.tabs(root, SECOND_SESSION)
                self.emit_navigation(running, driver, "tab-2", "file:///private/hosts")
                self.restart(running)
                first = self.request(root, FIRST_SESSION, "page.get_url")
                second = self.request(root, SECOND_SESSION, "page.get_url")
                open_tabs = set(driver.tabs)

        self.assertEqual("succeeded", first["status"])
        self.assertEqual("succeeded", second["status"])
        self.assertEqual([], driver.navigation_calls)
        self.assertEqual({"tab-1", "tab-2"}, open_tabs)

    def test_opening_a_url_in_a_remembered_tab_does_not_visit_its_old_page(
        self,
    ) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.restart(running)
                before = len(driver.navigation_calls)
                self.request(root, FIRST_SESSION, "page.open", {"url": SECOND_URL})

        self.assertEqual(
            [("tab-1", SECOND_URL)],
            [call[:2] for call in driver.navigation_calls[before:]],
        )

    def test_selecting_or_closing_a_remembered_tab_does_not_reopen_it(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.request(root, FIRST_SESSION, "tab.new", {"url": SECOND_URL})
                self.restart(running)
                creations = driver.create_tab_calls
                navigations = len(driver.navigation_calls)
                closures = list(driver.closed_tabs)
                selected = self.request(
                    root, FIRST_SESSION, "tab.select", {"tab_id": "tab-1"}
                )
                closed = self.request(
                    root, FIRST_SESSION, "tab.close", {"tab_id": "tab-2"}
                )
                tabs = self.tabs(root)

        self.assertEqual("succeeded", selected["status"])
        self.assertEqual("succeeded", closed["status"])
        self.assertEqual(creations, driver.create_tab_calls)
        self.assertEqual(navigations, len(driver.navigation_calls))
        self.assertEqual(closures, driver.closed_tabs)
        self.assertEqual(
            [("tab-1", True, False)],
            [(tab["tab_id"], tab["current"], tab["loaded"]) for tab in tabs],
        )

    def test_remembered_tabs_count_toward_the_tab_limit(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                for _ in range(8):
                    self.request(root, FIRST_SESSION, "tab.new")
                self.restart(running)
                refused = self.request(root, FIRST_SESSION, "tab.new")

        self.assertEqual("tab_limit_reached", self.error_code(refused))

    def test_a_failed_reopen_keeps_the_tab_remembered_for_the_next_use(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                self.restart(running)
                driver.navigation_error = navigation_failure(
                    NavigationFailureReason.NAME_NOT_RESOLVED
                )
                failed = self.request(root, FIRST_SESSION, "page.get_url")
                after_failure = (self.tabs(root), set(driver.tabs))
                driver.navigation_error = None
                retried = self.request(root, FIRST_SESSION, "page.get_url")

        self.assertEqual("navigation_failed", self.error_code(failed))
        self.assertEqual(set(), after_failure[1])
        self.assertFalse(after_failure[0][0]["loaded"])
        self.assertEqual("succeeded", retried["status"])
        self.assertEqual(("tab-1", FIRST_FINAL), driver.navigation_calls[-1][:2])

    def test_pages_that_close_because_the_browser_died_stay_remembered(self) -> None:
        driver = _FailingDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.running(root, driver) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
                generation = running.broker._browser_generation
                driver.crash()
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.wait_until(
                    lambda: (
                        running.broker._browser_generation > generation
                        and self.status() == "running"
                    )
                )
                tabs = self.tabs(root)

        self.assertEqual(
            [("tab-1", FIRST_FINAL, False)],
            [(tab["tab_id"], tab["url"], tab.get("loaded", True)) for tab in tabs],
        )

    def test_last_urls_never_reach_the_journal(self) -> None:
        driver = _FailingDriver()
        private = "https://private.example/account?token=secret"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal = root / "journal"
            with self.running(root, driver, journal) as running:
                self.request(root, FIRST_SESSION, "page.open", {"url": private})
                self.restart(running)
                self.request(root, FIRST_SESSION, "page.get_url")
            stored = b"".join(
                path.read_bytes() for path in journal.rglob("*") if path.is_file()
            )

        self.assertTrue(stored)
        for forbidden in (b"private.example", b"secret", b"account"):
            self.assertNotIn(forbidden, stored)

    def test_a_broker_restart_starts_sessions_fresh(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            first_driver = _FailingDriver()
            with self.running(root, first_driver):
                self.request(root, FIRST_SESSION, "page.open", {"url": FIRST_URL})
            second_driver = _FailingDriver()
            with self.running(root, second_driver):
                response = self.request(root, FIRST_SESSION, "tab.list")

        self.assertNotIn("warnings", response)
        self.assertEqual(
            [("tab-1", "about:blank")],
            [
                (tab["tab_id"], tab["url"])
                for tab in cast("list[dict[str, object]]", result_of(response)["tabs"])
            ],
        )
        self.assertEqual([], second_driver.navigation_calls)


if __name__ == "__main__":
    unittest.main()
