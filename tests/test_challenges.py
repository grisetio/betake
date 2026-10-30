from __future__ import annotations

import unittest
from collections.abc import Callable
from dataclasses import replace
from datetime import UTC, datetime

from live_web.challenges import (
    CHALLENGE_DEADLINE_RESERVE_MS,
    ChallengeHandler,
    ChallengeNeedsHuman,
    ChallengeResolution,
    SettledPage,
)
from live_web.deadlines import Deadline, engine_deadline
from live_web.driver import DriverPageLoad, DriverTab
from live_web.page_classifier import (
    CONTENT_RULES,
    AbckState,
    ChallengeKind,
    ChallengeOutcome,
    PageSignals,
    classify,
)
from live_web.registry import CHALLENGE_WAIT_SECONDS, CONSENT_WALL_WAIT_SECONDS
from tests.broker_test_support import FakeDriver

REOPENS_AT = int(datetime(2026, 1, 20, 12, 10, tzinfo=UTC).timestamp())
TAB = "tab-1"
URL = "https://example.com/"
CLOUDFLARE_WIDGET = "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/x"


def page(
    title: str = "Home",
    *,
    frames: tuple[str, ...] = (),
    body: str = "Welcome",
) -> PageSignals:
    return PageSignals(URL, title, 200, frames, (), AbckState.ABSENT, body, len(body))


NORMAL = page()
AUTOMATIC = page("Just a moment...")
CHECKBOX = page("Just a moment...", frames=(CLOUDFLARE_WIDGET,))
PUZZLE = page(frames=("https://newassets.hcaptcha.com/captcha/v1/hcaptcha.html",))
BLOCKED = page(body="Sorry, you have been blocked")
REFUSED = page(body="AI agents are not permitted on this site.")
CONSENT_WALL = PageSignals(
    "https://consent.google.com/d?continue=https://www.google.com/search?q%3Dx",
    "Personalization settings & cookies",
    200,
    (),
    (),
    AbckState.ABSENT,
    "Reject all Accept all",
    21,
)
COOKIE_BANNER = page("Cookie preferences")
RICH_AUTOMATIC = replace(page(body="Performing security verification"), link_count=40)


class ManualClock:
    def __init__(self) -> None:
        self.now = 1_000.0
        self.sleeps = 0

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        self.sleeps += 1
        self.now = max(self.now, deadline)


class Scenario:
    def __init__(self, script: Callable[[ManualClock, int], PageSignals]) -> None:
        self.clock = ManualClock()
        self.started = self.clock.now
        self.reads = 0
        self.script = script
        self.driver = FakeDriver()
        self.driver.tabs[TAB] = DriverTab(TAB, URL, "")
        self.driver.current_signals = self.read
        self.clicked_at: float | None = None
        self.handler = ChallengeHandler(self.driver, self.clock)

    async def read(self, tab_id: str) -> PageSignals:
        self.reads += 1
        return self.script(self.clock, len(self.driver.checkbox_clicks))

    @property
    def waited(self) -> float:
        return self.clock.now - self.started

    async def resolve(
        self, timeout_ms: int | None = None
    ) -> ChallengeResolution | None:
        return (await self.settle(timeout_ms)).resolution

    async def settle(
        self, timeout_ms: int | None = None, landing: DriverPageLoad | None = None
    ) -> SettledPage:
        if timeout_ms is None:
            return await self.handler.settle(TAB, landing)
        with engine_deadline(Deadline(self.clock, timeout_ms)):
            return await self.handler.settle(TAB, landing)


def clears_after(seconds: float, challenge: PageSignals) -> Scenario:
    scenario = Scenario(
        lambda clock, clicks: (
            challenge if clock.now - scenario.started < seconds else NORMAL
        )
    )
    return scenario


class AutomaticChallengeTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_page_that_is_not_a_challenge_is_left_alone(self) -> None:
        scenario = Scenario(lambda clock, clicks: NORMAL)

        self.assertIsNone(await scenario.resolve())
        self.assertEqual(0.0, scenario.waited)
        self.assertEqual([], scenario.driver.checkbox_clicks)

    async def test_unreadable_signals_are_not_treated_as_a_challenge(self) -> None:
        scenario = Scenario(lambda clock, clicks: NORMAL)
        scenario.driver.current_signals = None

        self.assertIsNone(await scenario.resolve())

    async def test_an_automatic_check_is_waited_out_without_input(self) -> None:
        scenario = clears_after(1.0, AUTOMATIC)

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.CLEARED_AUTOMATICALLY, resolution.outcome)
        self.assertEqual("cloudflare_challenge_title", resolution.classification.rule)
        self.assertEqual(URL, resolution.url)
        self.assertGreaterEqual(scenario.waited, 1.0)
        self.assertLess(scenario.waited, 2.0)
        self.assertEqual([], scenario.driver.checkbox_clicks)

    async def test_an_automatic_check_that_never_clears_gives_up_at_the_bound(
        self,
    ) -> None:
        scenario = Scenario(lambda clock, clicks: AUTOMATIC)

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual(CHALLENGE_WAIT_SECONDS, scenario.waited)
        self.assertEqual([], scenario.driver.checkbox_clicks)

    async def test_the_wait_is_also_bound_by_the_request_deadline(self) -> None:
        scenario = Scenario(lambda clock, clicks: AUTOMATIC)

        resolution = await scenario.resolve(timeout_ms=3_000)

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual(
            (3_000 - CHALLENGE_DEADLINE_RESERVE_MS) / 1000, scenario.waited
        )

    async def test_an_exhausted_deadline_gives_up_without_waiting(self) -> None:
        scenario = Scenario(lambda clock, clicks: AUTOMATIC)

        resolution = await scenario.resolve(timeout_ms=CHALLENGE_DEADLINE_RESERVE_MS)

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual(0.0, scenario.waited)

    async def test_a_deadline_longer_than_the_bound_does_not_extend_it(self) -> None:
        scenario = Scenario(lambda clock, clicks: AUTOMATIC)

        await scenario.resolve(timeout_ms=120_000)

        self.assertEqual(CHALLENGE_WAIT_SECONDS, scenario.waited)

    async def test_a_check_confirmed_by_its_status_is_not_cleared_while_it_shows(
        self,
    ) -> None:
        scenario = Scenario(lambda clock, clicks: RICH_AUTOMATIC)

        settled = await scenario.settle(landing=DriverPageLoad(URL, 403))

        assert settled.resolution is not None
        self.assertEqual(
            "cloudflare_security_verification_text",
            settled.resolution.classification.rule,
        )
        self.assertIs(ChallengeOutcome.UNRESOLVED, settled.resolution.outcome)
        self.assertEqual(CHALLENGE_WAIT_SECONDS, scenario.waited)

    async def test_a_check_confirmed_by_its_status_clears_when_its_wording_goes(
        self,
    ) -> None:
        scenario = clears_after(1.0, RICH_AUTOMATIC)

        settled = await scenario.settle(landing=DriverPageLoad(URL, 403))

        assert settled.resolution is not None
        self.assertIs(
            ChallengeOutcome.CLEARED_AUTOMATICALLY, settled.resolution.outcome
        )
        self.assertGreaterEqual(scenario.waited, 1.0)

    async def test_a_page_that_turns_into_a_block_is_unresolved_at_once(self) -> None:
        scenario = Scenario(
            lambda clock, clicks: (
                AUTOMATIC if clock.now == scenario.started else BLOCKED
            )
        )

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertLess(scenario.waited, 1.0)

    async def test_signals_that_fail_mid_wait_do_not_count_as_cleared(self) -> None:
        scenario = Scenario(lambda clock, clicks: AUTOMATIC)

        async def flaky(tab_id: str) -> PageSignals:
            elapsed = scenario.waited
            if scenario.reads and elapsed < 2.0:
                scenario.reads += 1
                raise RuntimeError("navigating")
            scenario.reads += 1
            return NORMAL if elapsed >= 3.0 else AUTOMATIC

        scenario.driver.current_signals = flaky

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.CLEARED_AUTOMATICALLY, resolution.outcome)
        self.assertGreaterEqual(scenario.waited, 3.0)


class CheckboxChallengeTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_checkbox_is_clicked_once_and_then_waited_on(self) -> None:
        scenario = Scenario(
            lambda clock, clicks: (
                NORMAL if clicks and scenario.waited >= 0.5 else CHECKBOX
            )
        )
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, resolution.outcome)
        self.assertIs(ChallengeKind.CHECKBOX, resolution.classification.challenge_kind)
        self.assertEqual([TAB], scenario.driver.checkbox_clicks)

    async def test_a_checkbox_that_reappears_is_not_clicked_again(self) -> None:
        scenario = Scenario(lambda clock, clicks: CHECKBOX)
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual([TAB], scenario.driver.checkbox_clicks)
        self.assertEqual(CHALLENGE_WAIT_SECONDS, scenario.waited)

    async def test_a_checkbox_that_is_not_there_yet_is_looked_for_again(self) -> None:
        attempts = 0

        async def appears_third_time(tab_id: str) -> bool:
            nonlocal attempts
            attempts += 1
            return attempts == 3

        scenario = Scenario(lambda clock, clicks: NORMAL if attempts >= 3 else CHECKBOX)
        scenario.driver.checkbox_click = appears_third_time

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, resolution.outcome)
        self.assertEqual(3, len(scenario.driver.checkbox_clicks))

    async def test_a_checkbox_that_clears_before_it_appears_needs_no_click(
        self,
    ) -> None:
        scenario = clears_after(1.0, CHECKBOX)

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.CLEARED_AUTOMATICALLY, resolution.outcome)

    async def test_an_automatic_page_that_grows_a_checkbox_gets_one_click(self) -> None:
        scenario = Scenario(
            lambda clock, clicks: (
                NORMAL if clicks else AUTOMATIC if scenario.waited < 1.0 else CHECKBOX
            )
        )
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeKind.CHECKBOX, resolution.classification.challenge_kind)
        self.assertIs(ChallengeOutcome.CLEARED_BY_CLICK, resolution.outcome)
        self.assertEqual(1, len(scenario.driver.checkbox_clicks))

    async def test_a_click_that_raises_is_treated_as_no_checkbox(self) -> None:
        async def broken(tab_id: str) -> bool:
            raise RuntimeError("frame detached")

        scenario = Scenario(lambda clock, clicks: CHECKBOX)
        scenario.driver.checkbox_click = broken

        resolution = await scenario.resolve(timeout_ms=2_000)

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)

    async def test_a_puzzle_after_the_click_is_not_attempted(self) -> None:
        scenario = Scenario(lambda clock, clicks: PUZZLE if clicks else CHECKBOX)
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual(1, len(scenario.driver.checkbox_clicks))
        self.assertLess(scenario.waited, 1.0)


class ConsentWallTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_consent_wall_is_waited_out_until_it_redirects(self) -> None:
        scenario = clears_after(4.0, CONSENT_WALL)

        self.assertEqual(SettledPage(None, True), await scenario.settle())
        self.assertGreaterEqual(scenario.waited, 4.0)
        self.assertLess(scenario.waited, 5.0)

    async def test_a_consent_wall_that_stays_gives_up_at_the_bound(self) -> None:
        scenario = Scenario(lambda clock, clicks: CONSENT_WALL)

        self.assertIsNone(await scenario.resolve())
        self.assertEqual(CONSENT_WALL_WAIT_SECONDS, scenario.waited)

    async def test_a_consent_wall_wait_is_bound_by_the_request_deadline(
        self,
    ) -> None:
        scenario = Scenario(lambda clock, clicks: CONSENT_WALL)

        self.assertIsNone(await scenario.resolve(timeout_ms=3_000))
        self.assertLessEqual(
            scenario.waited, (3_000 - CHALLENGE_DEADLINE_RESERVE_MS) / 1000
        )

    async def test_a_cookie_banner_on_an_ordinary_page_costs_no_wait(self) -> None:
        scenario = Scenario(lambda clock, clicks: COOKIE_BANNER)

        self.assertEqual(SettledPage(None, False), await scenario.settle())
        self.assertEqual(0.0, scenario.waited)

    async def test_a_challenge_behind_a_consent_wall_is_still_handled(self) -> None:
        scenario = Scenario(
            lambda clock, clicks: (
                CONSENT_WALL if clock.now - scenario.started < 2.0 else AUTOMATIC
            )
        )

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)


class PuzzleChallengeTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_puzzle_is_never_attempted_or_waited_on(self) -> None:
        scenario = Scenario(lambda clock, clicks: PUZZLE)
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertIs(ChallengeKind.PUZZLE, resolution.classification.challenge_kind)
        self.assertEqual("hcaptcha", resolution.classification.vendor)
        self.assertEqual(0.0, scenario.waited)
        self.assertEqual([], scenario.driver.checkbox_clicks)

    async def test_a_challenge_without_a_declared_kind_is_a_puzzle(self) -> None:
        undeclared = page("Verification Required")
        declared = {rule.name: rule.challenge_kind for rule in CONTENT_RULES}
        self.assertIsNone(declared["bot_check_title"])
        scenario = Scenario(lambda clock, clicks: undeclared)
        scenario.driver.checkbox_click = _succeeds

        resolution = await scenario.resolve()

        assert resolution is not None
        self.assertEqual("bot_check_title", resolution.classification.rule)
        self.assertIs(ChallengeOutcome.UNRESOLVED, resolution.outcome)
        self.assertEqual([], scenario.driver.checkbox_clicks)


class BlockedLandingTests(unittest.IsolatedAsyncioTestCase):
    async def test_a_page_blocked_on_landing_is_reported_without_a_wait(
        self,
    ) -> None:
        scenario = Scenario(lambda clock, clicks: BLOCKED)

        self.assertEqual(SettledPage(None, False, True), await scenario.settle())
        self.assertEqual(0.0, scenario.waited)

    async def test_a_refusal_on_landing_is_reported_without_a_wait_or_click(
        self,
    ) -> None:
        scenario = Scenario(lambda clock, clicks: REFUSED)

        self.assertEqual(
            SettledPage(None, False, refused=True), await scenario.settle()
        )
        self.assertEqual(0.0, scenario.waited)
        self.assertEqual([], scenario.driver.checkbox_clicks)

    async def test_a_challenge_that_turns_into_a_refusal_stops_as_refused(
        self,
    ) -> None:
        scenario = Scenario(
            lambda clock, clicks: CHECKBOX if clock.now == scenario.started else REFUSED
        )

        settled = await scenario.settle()

        self.assertEqual(SettledPage(None, False, refused=True), settled)
        self.assertLess(scenario.waited, 1.0)

    async def test_the_landing_status_joins_the_signals_of_its_own_document(
        self,
    ) -> None:
        protected = PageSignals(
            URL, "", None, (), ("datadome",), AbckState.ABSENT, "", 0
        )
        scenario = Scenario(lambda clock, clicks: protected)

        unknown = await scenario.settle()
        landed = await scenario.settle(landing=DriverPageLoad(f"{URL}#top", 403))
        elsewhere = await scenario.settle(
            landing=DriverPageLoad("https://example.com/earlier", 403)
        )

        self.assertEqual(
            [False, True, False],
            [settled.blocked for settled in (unknown, landed, elsewhere)],
        )


class ChallengeNeedsHumanTests(unittest.TestCase):
    def test_the_detail_is_one_line_naming_the_vendor_kind_and_reopen_time(
        self,
    ) -> None:
        resolution = ChallengeResolution(
            URL, classify(CHECKBOX), ChallengeOutcome.UNRESOLVED
        )

        error = ChallengeNeedsHuman(resolution, "example.com", REOPENS_AT)

        self.assertEqual("challenge_needs_human", error.code)
        self.assertEqual(
            "cloudflare checkbox did not clear, needs a human; "
            "example.com reopens at 2026-01-20T12:10:00Z",
            error.detail,
        )
        self.assertNotIn("\n", error.detail)

    def test_an_undeclared_kind_is_reported_as_a_puzzle(self) -> None:
        resolution = ChallengeResolution(
            URL, classify(page("Verification Required")), ChallengeOutcome.UNRESOLVED
        )

        error = ChallengeNeedsHuman(resolution, "example.com", REOPENS_AT)

        self.assertTrue(
            error.detail.startswith("unidentified puzzle did not clear, needs a human")
        )


async def _succeeds(tab_id: str) -> bool:
    return True


if __name__ == "__main__":
    unittest.main()
