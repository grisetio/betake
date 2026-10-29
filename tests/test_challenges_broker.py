from __future__ import annotations

import asyncio
import itertools
import tempfile
import unittest
from dataclasses import replace
from datetime import UTC, datetime
from pathlib import Path
from typing import cast

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.driver import DriverPageLoad, DriverTab, LoadState
from live_web.journal import (
    JournalQuery,
    PageLoadEvent,
    QueryScope,
    SQLiteJournal,
)
from live_web.page_classifier import (
    AbckState,
    ChallengeOutcome,
    PageClass,
    PageSignals,
)
from live_web.site_pacing import SiteBreaker
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
    result_of,
)

NOW = datetime(2026, 3, 1, 12, 0, 0, tzinfo=UTC)
SESSION = "challenge-session"
SITE = "https://shield.example"
CLOUDFLARE_WIDGET = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/x"
HCAPTCHA_FRAME = "https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html"
CLEARS_AFTER_SECONDS = 0.3
WAIT_SECONDS = 1.0
BLOCKED_TITLE = "Secret restricted title"
BLOCKED_BODY = "Secret access words for account 4242"


def signals(url: str, title: str, frames: tuple[str, ...] = ()) -> PageSignals:
    return PageSignals(url, title, 200, frames, (), AbckState.ABSENT, "Welcome", 7)


def blocked_signals(url: str, status: int | None) -> PageSignals:
    return PageSignals(
        url,
        BLOCKED_TITLE,
        status,
        (),
        ("datadome",),
        AbckState.ABSENT,
        BLOCKED_BODY,
        len(BLOCKED_BODY),
    )


REFUSAL_BODY = "Secret basket 4242\nAI agents are not permitted on this site."


def refused_signals(url: str, status: int | None) -> PageSignals:
    return PageSignals(
        url,
        BLOCKED_TITLE,
        status,
        (),
        (),
        AbckState.ABSENT,
        REFUSAL_BODY,
        len(REFUSAL_BODY),
    )


async def stuck(load: DriverPageLoad) -> PageSignals:
    return signals(load.url, "Just a moment...")


class ChallengeDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.landed_at: dict[str, float] = {}
        self.clicked: set[str] = set()
        self.current_signals = self.scripted
        self.page_signals = self.after_the_fact
        self.checkbox_click = self.click_checkbox

    async def after_the_fact(self, load: DriverPageLoad) -> PageSignals:
        if "/refused" in load.url or "/checkbox-then-refused" in load.url:
            return refused_signals(load.url, load.status)
        if "/blocked" in load.url:
            return blocked_signals(load.url, load.status)
        return signals(load.url, "Home")

    async def scripted(self, tab_id: str) -> PageSignals:
        url = self.tabs[tab_id].url
        elapsed = asyncio.get_running_loop().time() - self.landed_at[tab_id]
        if url.endswith("/auto-clears") and elapsed < CLEARS_AFTER_SECONDS:
            return signals(url, "Just a moment...")
        if url.endswith("/auto-stuck"):
            return signals(url, "Just a moment...")
        if url.endswith("/checkbox-clears") and tab_id not in self.clicked:
            return signals(url, "Just a moment...", (CLOUDFLARE_WIDGET,))
        if url.endswith("/checkbox-loop"):
            return signals(url, "Just a moment...", (CLOUDFLARE_WIDGET,))
        if url.endswith("/puzzle"):
            return signals(url, "Security check", (HCAPTCHA_FRAME,))
        if url.endswith("/checkbox-then-refused") and tab_id not in self.clicked:
            return signals(url, "Just a moment...", (CLOUDFLARE_WIDGET,))
        if "/refused" in url or url.endswith("/checkbox-then-refused"):
            return refused_signals(url, None)
        if "/blocked" in url:
            return blocked_signals(url, None)
        return replace(signals(url, "Home"), status=None)

    async def click_checkbox(self, tab_id: str) -> bool:
        self.clicked.add(tab_id)
        return True

    def land(self, tab_id: str, url: str) -> DriverTab:
        tab = DriverTab(tab_id, url, "Landed")
        self.tabs[tab_id] = tab
        self.landed_at[tab_id] = asyncio.get_running_loop().time()
        self.queue_page_load(
            tab_id, url, 403 if "/auto" in url or "/blocked" in url else 200
        )
        return tab

    async def navigate(
        self, tab_id: str, url: str, *, wait_until: LoadState
    ) -> DriverTab:
        self.navigation_calls.append((tab_id, url, wait_until))
        return self.land(tab_id, url)

    async def reload(self, tab_id: str, *, wait_until: LoadState) -> DriverTab:
        self.reload_calls.append((tab_id, wait_until))
        return self.land(tab_id, self.tabs[tab_id].url)


class ChallengeBrokerTests(unittest.TestCase):
    request_ids = itertools.count()

    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.journal_dir = self.root / "journal"

    def broker(self, driver: ChallengeDriver) -> Broker:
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
            wall_clock=lambda: NOW,
            challenge_wait_seconds=WAIT_SECONDS,
        )

    def request(
        self, operation: str, arguments: dict[str, object] | None = None
    ) -> dict[str, object]:
        with open_command_request(
            self.root / "broker.sock",
            session=SESSION,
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

    def open_page(self, path: str) -> dict[str, object]:
        return self.request("page.open", {"url": f"{SITE}/{path}"})

    def saved_breakers(self) -> dict[str, SiteBreaker]:
        journal = SQLiteJournal.open(self.journal_dir)
        try:
            return journal.breaker_states()
        finally:
            journal.close()

    def saved_refusals(self) -> dict[str, int]:
        journal = SQLiteJournal.open(self.journal_dir)
        try:
            return journal.refused_sites()
        finally:
            journal.close()

    def journaled_loads(self) -> list[PageLoadEvent]:
        journal = SQLiteJournal.open(self.journal_dir)
        try:
            records = journal.query(QueryScope.administrator(), JournalQuery()).records
        finally:
            journal.close()
        return [
            record.event
            for record in reversed(records)
            if isinstance(record.event, PageLoadEvent)
        ]

    def challenge_events(self) -> list[PageLoadEvent]:
        return [
            event
            for event in self.journaled_loads()
            if event.page_class is PageClass.CHALLENGE
        ]

    def test_an_automatic_check_that_clears_returns_the_cleared_page(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            terminal = self.open_page("auto-clears")
            again = self.open_page("clean")

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual(f"{SITE}/auto-clears", result_of(terminal)["final_url"])
        self.assertEqual("succeeded", again["status"])
        self.assertEqual([], driver.checkbox_clicks)
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.CLEARED_AUTOMATICALLY, event.challenge_outcome)
        self.assertEqual(
            ("cloudflare", "cloudflare_challenge_title"), (event.vendor, event.rule)
        )
        self.assertEqual({}, self.saved_breakers())

    def test_an_automatic_check_that_never_clears_needs_a_human(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("auto-stuck"))
            refused = self.error_of(self.open_page("clean"))

        self.assertEqual("challenge_needs_human", error["code"])
        self.assertEqual(
            "cloudflare automatic did not clear, needs a human; "
            "shield.example reopens at 2026-03-01T12:10:00Z",
            error["detail"],
        )
        self.assertEqual("site_cooling_down", refused["code"])
        self.assertEqual([], driver.checkbox_clicks)
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.UNRESOLVED, event.challenge_outcome)
        self.assertEqual(["shield.example"], list(self.saved_breakers()))

    def test_a_checkbox_that_clears_after_one_click_returns_the_cleared_page(
        self,
    ) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            terminal = self.open_page("checkbox-clears")
            again = self.open_page("clean")

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual("succeeded", again["status"])
        self.assertEqual(["tab-1"], driver.checkbox_clicks)
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, event.challenge_outcome)
        self.assertEqual({}, self.saved_breakers())

    def test_a_checkbox_that_reappears_is_clicked_once_and_needs_a_human(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("checkbox-loop"))
            refused = self.error_of(self.open_page("clean"))

        self.assertEqual("challenge_needs_human", error["code"])
        self.assertEqual(
            "cloudflare checkbox did not clear, needs a human; "
            "shield.example reopens at 2026-03-01T12:10:00Z",
            error["detail"],
        )
        self.assertEqual("site_cooling_down", refused["code"])
        self.assertEqual(1, len(driver.checkbox_clicks))
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.UNRESOLVED, event.challenge_outcome)
        self.assertEqual(["shield.example"], list(self.saved_breakers()))

    def test_a_puzzle_is_never_attempted_and_goes_to_the_human(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("puzzle"))

        self.assertEqual("challenge_needs_human", error["code"])
        self.assertEqual(
            "hcaptcha puzzle did not clear, needs a human; "
            "shield.example reopens at 2026-03-01T12:10:00Z",
            error["detail"],
        )
        self.assertEqual([], driver.checkbox_clicks)
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.UNRESOLVED, event.challenge_outcome)
        self.assertEqual(["shield.example"], list(self.saved_breakers()))

    def test_a_new_tab_that_lands_on_a_puzzle_keeps_its_tab_and_fails(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.request("tab.new", {"url": f"{SITE}/puzzle"}))
            tabs = self.request("tab.list")

        self.assertEqual("challenge_needs_human", error["code"])
        listed = cast("list[dict[str, object]]", result_of(tabs)["tabs"])
        self.assertIn(f"{SITE}/puzzle", [tab["url"] for tab in listed])

    def test_a_new_tab_that_clears_reports_the_cleared_page(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            terminal = self.request("tab.new", {"url": f"{SITE}/auto-clears"})

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual(f"{SITE}/auto-clears", result_of(terminal)["url"])
        [event] = self.challenge_events()
        self.assertIs(ChallengeOutcome.CLEARED_AUTOMATICALLY, event.challenge_outcome)

    def test_a_reload_that_lands_on_a_checkbox_is_handled_too(self) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            self.open_page("clean")
            driver.tabs["tab-1"] = DriverTab("tab-1", f"{SITE}/checkbox-clears", "")
            terminal = self.request("page.reload")

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual(["tab-1"], driver.checkbox_clicks)

    def test_a_blocked_page_fails_the_open_with_only_its_site_and_reopen_time(
        self,
    ) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("blocked/private-path?token=abc"))
            refused = self.error_of(self.open_page("clean"))

        self.assertEqual("site_blocked", error["code"])
        self.assertEqual(
            "shield.example blocked this load and offers nothing to solve; "
            "automated navigation reopens at 2026-03-01T12:10:00Z",
            error["detail"],
        )
        for secret in (BLOCKED_TITLE, BLOCKED_BODY, "private-path", "token", "4242"):
            self.assertNotIn(secret, error["detail"])
        self.assertEqual("site_cooling_down", refused["code"])
        self.assertEqual([], driver.checkbox_clicks)
        [event] = self.journaled_loads()
        self.assertEqual(
            (PageClass.BLOCKED, "datadome_cookie_forbidden", 403),
            (event.page_class, event.rule, event.http_status),
        )
        self.assertEqual(["shield.example"], list(self.saved_breakers()))

    def test_a_refusal_fails_the_open_with_only_its_site_and_stops_there(
        self,
    ) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("refused/private-path?token=abc"))
            again = self.error_of(self.open_page("clean"))
            navigations = len(driver.navigation_calls)

        self.assertEqual("site_refuses_agents", error["code"])
        self.assertEqual(
            "shield.example refuses AI agents acting for a user, so live-web will "
            "not continue there; tell the user",
            error["detail"],
        )
        for secret in (BLOCKED_TITLE, "Secret basket", "private-path", "token"):
            self.assertNotIn(secret, error["detail"])
        self.assertEqual(error, again)
        self.assertEqual(1, navigations)
        self.assertEqual([], driver.checkbox_clicks)
        [event] = self.journaled_loads()
        self.assertEqual(
            (PageClass.REFUSED, "site", "agent_refusal_text", 200),
            (event.page_class, event.vendor, event.rule, event.http_status),
        )
        self.assertEqual(["shield.example"], list(self.saved_refusals()))
        self.assertEqual({}, self.saved_breakers())

    def test_a_refusal_survives_a_broker_restart(self) -> None:
        with RunningBroker(self.broker(ChallengeDriver())):
            self.open_page("refused")
        driver = ChallengeDriver()

        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("clean"))

        self.assertEqual("site_refuses_agents", error["code"])
        self.assertEqual([], driver.navigation_calls)

    def test_a_challenge_that_turns_into_a_refusal_stops_without_a_handoff(
        self,
    ) -> None:
        driver = ChallengeDriver()
        with RunningBroker(self.broker(driver)):
            error = self.error_of(self.open_page("checkbox-then-refused"))

        self.assertEqual("site_refuses_agents", error["code"])
        self.assertEqual(["tab-1"], driver.checkbox_clicks)
        self.assertEqual(
            [PageClass.REFUSED], [event.page_class for event in self.journaled_loads()]
        )
        self.assertEqual(["shield.example"], list(self.saved_refusals()))
        self.assertEqual({}, self.saved_breakers())

    def test_a_landing_status_is_never_paired_with_another_document(
        self,
    ) -> None:
        driver = ChallengeDriver()

        async def moved_on(tab_id: str) -> PageSignals:
            return blocked_signals(f"{SITE}/elsewhere", None)

        driver.current_signals = moved_on
        with RunningBroker(self.broker(driver)):
            terminal = self.open_page("blocked")

        self.assertEqual("succeeded", terminal["status"])

    def test_an_unreadable_page_is_left_to_the_end_of_request_classification(
        self,
    ) -> None:
        driver = ChallengeDriver()
        driver.current_signals = None
        driver.page_signals = stuck
        with RunningBroker(self.broker(driver)):
            terminal = self.open_page("auto-stuck")
            refused = self.error_of(self.open_page("clean"))

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual("site_cooling_down", refused["code"])
        [event] = self.challenge_events()
        self.assertIsNone(event.challenge_outcome)


if __name__ == "__main__":
    unittest.main()
