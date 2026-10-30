from __future__ import annotations

import asyncio
import itertools
import json
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from datetime import UTC, datetime, timedelta
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import DriverPageLoad, DriverTab, LoadState
from live_web.journal import SQLiteJournal
from live_web.page_classifier import AbckState, PageSignals
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)

NOW = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
SESSIONS = ("first", "second")
CHALLENGED = "https://challenged.example/page"
CLEAN = "https://clean.example/page"


class WallClock:
    def __init__(self) -> None:
        self.now = NOW

    def __call__(self) -> datetime:
        return self.now


class SiteDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.active = 0
        self.peak = 0
        self.navigation_delay = 0.0
        self.page_signals = self.scripted

    async def scripted(self, load: DriverPageLoad) -> PageSignals:
        challenged = "challenged" in load.url
        return PageSignals(
            load.url,
            "Just a moment..." if challenged else "Home",
            403 if challenged else 200,
            (),
            (),
            AbckState.ABSENT,
            "",
            0,
        )

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.active += 1
        self.peak = max(self.peak, self.active)
        try:
            await asyncio.sleep(self.navigation_delay)
            tab = await super().navigate(tab_id, url, wait_until=wait_until)
        finally:
            self.active -= 1
        self.queue_page_load(tab_id, url, 403 if "challenged" in url else 200)
        return tab


class SitePacingBrokerTests(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.journal_dir = self.root / "journal"
        self.wall = WallClock()

    def broker(self, driver: SiteDriver) -> Broker:
        return Broker(
            self.root / "broker.sock",
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=lambda: SQLiteJournal.open(self.journal_dir),
            supervision=FIRST_RESTART_ONLY,
            wall_clock=self.wall,
        )

    def request(
        self,
        operation: str,
        arguments: dict[str, object] | None = None,
        session: str = SESSIONS[0],
    ) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=session,
            request_id=f"request-{next(self.request_ids)}",
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def error_of(self, terminal: dict[str, object]) -> dict[str, str]:
        self.assertEqual("failed", terminal["status"])
        error = terminal["error"]
        assert isinstance(error, dict)
        return error

    def challenge(self) -> None:
        self.assertEqual(
            "succeeded", self.request("page.open", {"url": CHALLENGED})["status"]
        )

    def test_a_challenge_blocks_the_next_navigation_to_that_site_only(self) -> None:
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            self.challenge()
            blocked = self.error_of(
                self.request("page.open", {"url": CHALLENGED + "/next"})
            )
            elsewhere = self.request("page.open", {"url": CLEAN})
            other_session = self.error_of(
                self.request("page.open", {"url": CHALLENGED}, session=SESSIONS[1])
            )

        self.assertEqual("site_cooling_down", blocked["code"])
        self.assertEqual(
            "challenged.example is cooling down after a block or challenge; automated "
            "navigation reopens at 2026-03-01T12:10:00Z",
            blocked["detail"],
        )
        self.assertEqual("succeeded", elsewhere["status"])
        self.assertEqual("site_cooling_down", other_session["code"])
        self.assertEqual(2, len(driver.navigation_calls))

    def test_every_navigation_command_is_refused_while_cooling_down(self) -> None:
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            self.challenge()
            tabs_before = driver.create_tab_calls
            navigations: tuple[tuple[str, dict[str, object]], ...] = (
                ("page.reload", {}),
                ("page.back", {}),
                ("page.forward", {}),
                ("tab.new", {"url": CHALLENGED}),
                ("page.open", {"url": CHALLENGED}),
            )
            refused = {
                operation: self.error_of(self.request(operation, arguments))["code"]
                for operation, arguments in navigations
            }
            tabs = self.request("tab.list")

        self.assertEqual({"site_cooling_down"}, set(refused.values()))
        self.assertEqual(5, len(refused))
        self.assertEqual(1, len(driver.navigation_calls))
        self.assertEqual([], driver.reload_calls)
        self.assertEqual([], driver.history_calls)
        self.assertEqual(tabs_before, driver.create_tab_calls)
        self.assertEqual("succeeded", tabs["status"])

    def test_commands_that_do_not_navigate_are_never_delayed_or_refused(self) -> None:
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            self.challenge()
            results = [
                self.request(operation)["status"]
                for operation in ("page.get_url", "page.get_title", "tab.list")
            ]

        self.assertEqual(["succeeded"] * 3, results)

    def test_breaker_state_survives_a_broker_restart(self) -> None:
        with RunningBroker(self.broker(SiteDriver())):
            self.challenge()
        self.wall.now = NOW + timedelta(minutes=5)

        with RunningBroker(self.broker(SiteDriver())):
            blocked = self.error_of(self.request("page.open", {"url": CHALLENGED}))
            self.wall.now = NOW + timedelta(minutes=10)
            reopened = self.request("page.open", {"url": CHALLENGED})

        self.assertEqual("site_cooling_down", blocked["code"])
        self.assertIn("reopens at 2026-03-01T12:10:00Z", blocked["detail"])
        self.assertEqual("succeeded", reopened["status"])

    def test_a_repeat_challenge_after_a_restart_doubles_the_cooldown(self) -> None:
        with RunningBroker(self.broker(SiteDriver())):
            self.challenge()
        self.wall.now = NOW + timedelta(minutes=10)
        with RunningBroker(self.broker(SiteDriver())):
            self.challenge()
            blocked = self.error_of(self.request("page.open", {"url": CHALLENGED}))

        self.assertIn("reopens at 2026-03-01T12:30:00Z", blocked["detail"])

    def test_reopening_a_remembered_tab_follows_site_pacing(self) -> None:
        admin = seed_credential_file(
            self.root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
        )
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            self.challenge()
            for action in ("stop", "start"):
                run_cli(self.root, ["admin", "browser", action], credential_path=admin)
            navigations = len(driver.navigation_calls)
            refused = self.error_of(self.request("page.get_url"))
            held = (len(driver.navigation_calls), set(driver.tabs))
            self.wall.now = NOW + timedelta(minutes=10)
            reopened = self.request("page.get_url")

        self.assertEqual("site_cooling_down", refused["code"])
        self.assertEqual((navigations, set()), held)
        self.assertEqual("succeeded", reopened["status"])
        self.assertEqual(
            ("tab-1", CHALLENGED + "/final"), driver.navigation_calls[-1][:2]
        )

    def test_pacing_is_shared_across_sessions(self) -> None:
        driver = SiteDriver()
        driver.navigation_delay = 0.05
        with RunningBroker(self.broker(driver)), ThreadPoolExecutor(2) as pool:
            futures = [
                pool.submit(
                    self.request,
                    "page.open",
                    {"url": CLEAN},
                    session,
                )
                for session in SESSIONS
            ]
            statuses = [future.result()["status"] for future in futures]

        self.assertEqual(["succeeded", "succeeded"], statuses)
        self.assertEqual(2, len(driver.navigation_calls))
        self.assertEqual(1, driver.peak)

    def test_a_wait_longer_than_the_request_deadline_fails_with_a_pacing_error(
        self,
    ) -> None:
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            for _ in range(3):
                self.assertEqual(
                    "succeeded", self.request("page.open", {"url": CLEAN})["status"]
                )
            late = self.error_of(
                self.request("page.open", {"url": CLEAN, "timeout_ms": 500})
            )

        self.assertEqual("pacing_timeout", late["code"])
        self.assertEqual(3, len(driver.navigation_calls))

    def test_the_detection_report_lists_open_cooldowns_and_pacing_waits(self) -> None:
        seeded = SQLiteJournal.open(self.journal_dir)
        seeded.record_pacing_wait("clean.example", 2_000)
        seeded.record_pacing_wait("clean.example", 1_000)
        seeded.close()
        admin = seed_credential_file(
            self.root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
        )
        with RunningBroker(self.broker(SiteDriver())):
            self.challenge()
            plain = run_cli(
                self.root, ["admin", "detection", "report"], credential_path=admin
            )
            structured = run_cli(
                self.root,
                ["admin", "detection", "report", "--json"],
                credential_path=admin,
            )

        result = json.loads(structured.stdout)["result"]
        self.assertEqual(
            [
                {
                    "site": "challenged.example",
                    "level": 1,
                    "reopens_at": "2026-03-01T12:10:00Z",
                }
            ],
            result["cooldowns"],
        )
        self.assertEqual(
            [{"site": "clean.example", "waits": 2, "wait_ms": 3_000}],
            result["pacing"],
        )
        self.assertIn(
            "cooldown\tchallenged.example\t1\t2026-03-01T12:10:00Z",
            plain.stdout.splitlines(),
        )
        self.assertIn("pacing\tclean.example\t2\t3000", plain.stdout.splitlines())

    def test_a_journaled_refusal_stops_the_site_and_is_reported(self) -> None:
        seeded = SQLiteJournal.open(self.journal_dir)
        seeded.save_refusal("clean.example", int(NOW.timestamp()))
        seeded.close()
        admin = seed_credential_file(
            self.root / "admin.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
        )
        driver = SiteDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.request("page.open", {"url": CLEAN}))
            plain = run_cli(
                self.root, ["admin", "detection", "report"], credential_path=admin
            )
            structured = run_cli(
                self.root,
                ["admin", "detection", "report", "--json"],
                credential_path=admin,
            )

        self.assertEqual("site_refuses_agents", error["code"])
        self.assertEqual([], driver.navigation_calls)
        self.assertEqual(
            [{"site": "clean.example", "refused_at": "2026-03-01T12:00:00Z"}],
            json.loads(structured.stdout)["result"]["refusals"],
        )
        self.assertIn(
            "refusal\tclean.example\t2026-03-01T12:00:00Z", plain.stdout.splitlines()
        )


if __name__ == "__main__":
    unittest.main()
