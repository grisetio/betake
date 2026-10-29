from __future__ import annotations

import asyncio
import math
import unittest
from datetime import UTC, datetime

from live_web.page_classifier import (
    LOOPBACK_SITE,
    ChallengeOutcome,
    PageClass,
    registrable_site,
)
from live_web.protocol.errors import (
    PACING_TIMEOUT,
    SITE_COOLING_DOWN,
    SITE_REFUSES_AGENTS,
)
from live_web.registry import (
    ACCOUNT_SITE_PACING,
    ACCOUNT_TIER_SITES,
    BREAKER_INITIAL_COOLDOWN_SECONDS,
    DEFAULT_SITE_PACING,
)
from live_web.site_pacing import (
    PacingTimeout,
    SiteBreaker,
    SiteCoolingDown,
    SitePacer,
    SiteRefusesAgents,
    opens_breaker,
)

EPOCH = 1_800_000_000
HOUR = 3_600
DAY = 86_400


class ManualClock:
    def __init__(self) -> None:
        self.now = 0.0
        self._waiters: list[tuple[float, asyncio.Event]] = []

    def time(self) -> float:
        return self.now

    def wall(self) -> datetime:
        return datetime.fromtimestamp(EPOCH + self.now, UTC)

    async def sleep_until(self, deadline: float) -> None:
        if self.now >= deadline:
            return
        waiter = asyncio.Event()
        self._waiters.append((deadline, waiter))
        await waiter.wait()

    async def advance(self, seconds: float) -> None:
        self.now += seconds
        ready = [item for item in self._waiters if item[0] <= self.now]
        self._waiters = [item for item in self._waiters if item[0] > self.now]
        for _, waiter in ready:
            waiter.set()
        await settle()


class JitteryClock(ManualClock):
    def time(self) -> float:
        self.now += 0.005
        return self.now


async def settle() -> None:
    for _ in range(20):
        await asyncio.sleep(0)


class PacerCase(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        self.clock = ManualClock()
        self.breakers: list[tuple[str, SiteBreaker]] = []
        self.waits: list[tuple[str, int]] = []
        self.refusals: list[tuple[str, int]] = []
        self.starts: list[tuple[str, float]] = []

    def pacer(self, account_sites: tuple[str, ...] = ()) -> SitePacer:
        return SitePacer(
            self.clock,
            self.clock.wall,
            account_sites=account_sites,
            on_breaker=lambda site, breaker: self.breakers.append((site, breaker)),
            on_wait=lambda site, wait_ms: self.waits.append((site, wait_ms)),
            on_refusal=lambda site, at: self.refusals.append((site, at)),
        )

    async def navigate(
        self,
        pacer: SitePacer,
        site: str,
        *,
        timeout_ms: int = 30_000,
        release: asyncio.Event | None = None,
    ) -> None:
        async with pacer.navigation(site, timeout_ms):
            self.starts.append((site, self.clock.time()))
            if release is not None:
                await release.wait()

    def start(
        self,
        pacer: SitePacer,
        site: str,
        *,
        timeout_ms: int = 30_000,
        release: asyncio.Event | None = None,
    ) -> asyncio.Task[None]:
        return asyncio.ensure_future(
            self.navigate(pacer, site, timeout_ms=timeout_ms, release=release)
        )

    def start_times(self, site: str) -> list[float]:
        return [started for name, started in self.starts if name == site]


class PerSiteLimitTests(PacerCase):
    async def test_default_tier_allows_a_burst_then_spaces_starts_by_the_gap(
        self,
    ) -> None:
        pacer = self.pacer()
        tasks = [self.start(pacer, "example.com") for _ in range(5)]
        await settle()

        self.assertEqual(DEFAULT_SITE_PACING.burst, len(self.starts))
        self.assertEqual([0.0, 0.0, 0.0], self.start_times("example.com"))

        await self.clock.advance(DEFAULT_SITE_PACING.min_gap_seconds - 0.5)
        self.assertEqual(3, len(self.starts))
        await self.clock.advance(0.5)
        self.assertEqual(4, len(self.starts))
        await self.clock.advance(DEFAULT_SITE_PACING.min_gap_seconds)
        await asyncio.gather(*tasks)
        self.assertEqual([0.0, 0.0, 0.0, 2.0, 4.0], self.start_times("example.com"))

    async def test_an_idle_site_regains_its_burst_allowance(self) -> None:
        pacer = self.pacer()
        for _ in range(3):
            await self.navigate(pacer, "example.com")
        await self.clock.advance(60)
        for _ in range(3):
            await self.navigate(pacer, "example.com")

        self.assertEqual([0.0] * 3 + [60.0] * 3, self.start_times("example.com"))

    async def test_sites_are_paced_independently(self) -> None:
        pacer = self.pacer()
        for _ in range(3):
            await self.navigate(pacer, "example.com")
        other = self.start(pacer, "example.org")
        await settle()

        self.assertTrue(other.done())
        self.assertEqual([0.0], self.start_times("example.org"))

    async def test_one_navigation_per_site_is_in_flight_at_a_time(self) -> None:
        pacer = self.pacer()
        first_release = asyncio.Event()
        first = self.start(pacer, "example.com", release=first_release)
        second = self.start(pacer, "example.com")
        elsewhere = self.start(pacer, "example.org", release=asyncio.Event())
        await settle()

        self.assertEqual(1, len(self.start_times("example.com")))
        self.assertEqual(1, len(self.start_times("example.org")))
        self.assertFalse(second.done())

        first_release.set()
        await settle()
        await first
        await second
        self.assertEqual(2, len(self.start_times("example.com")))
        elsewhere.cancel()
        await asyncio.gather(elsewhere, return_exceptions=True)

    async def test_a_failed_navigation_frees_the_slot(self) -> None:
        pacer = self.pacer()

        with self.assertRaises(RuntimeError):
            async with pacer.navigation("example.com", 30_000):
                raise RuntimeError

        await asyncio.wait_for(self.navigate(pacer, "example.com"), 1)

    async def test_waiting_for_a_slot_is_reported(self) -> None:
        pacer = self.pacer()
        tasks = [self.start(pacer, "example.com") for _ in range(4)]
        await settle()
        await self.clock.advance(2)
        await asyncio.gather(*tasks)

        self.assertEqual([("example.com", 2000)], self.waits)

    async def test_a_navigation_that_starts_at_once_reports_no_wait(self) -> None:
        self.clock = JitteryClock()
        pacer = self.pacer()
        for _ in range(DEFAULT_SITE_PACING.burst):
            await self.navigate(pacer, "example.com")

        self.assertEqual([], self.waits)

    async def test_local_sites_are_not_paced(self) -> None:
        pacer = self.pacer()
        for _ in range(10):
            await self.navigate(pacer, LOOPBACK_SITE)

        self.assertEqual([0.0] * 10, self.start_times(LOOPBACK_SITE))


class AccountTierTests(PacerCase):
    def test_registry_lists_only_registrable_names(self) -> None:
        for site in ACCOUNT_TIER_SITES:
            with self.subTest(site=site):
                self.assertEqual(site, registrable_site(f"https://{site}/"))

    def test_registry_names_the_major_sign_in_sites(self) -> None:
        self.assertLessEqual(
            {
                "google.com",
                "youtube.com",
                "github.com",
                "linkedin.com",
                "x.com",
                "reddit.com",
                "amazon.com",
                "facebook.com",
                "instagram.com",
                "microsoft.com",
            },
            ACCOUNT_TIER_SITES,
        )

    def test_account_tier_is_stricter_than_the_default(self) -> None:
        self.assertGreater(
            ACCOUNT_SITE_PACING.min_gap_seconds, DEFAULT_SITE_PACING.min_gap_seconds
        )
        self.assertLess(ACCOUNT_SITE_PACING.burst, DEFAULT_SITE_PACING.burst)

    async def test_account_sites_use_the_account_limits(self) -> None:
        pacer = self.pacer()
        tasks = [self.start(pacer, "github.com") for _ in range(4)]
        await settle()
        self.assertEqual(ACCOUNT_SITE_PACING.burst, len(self.starts))

        await self.clock.advance(ACCOUNT_SITE_PACING.min_gap_seconds)
        self.assertEqual(3, len(self.starts))
        await self.clock.advance(ACCOUNT_SITE_PACING.min_gap_seconds)
        await asyncio.gather(*tasks)
        self.assertEqual([0.0, 0.0, 5.0, 10.0], self.start_times("github.com"))

    async def test_operator_can_extend_the_account_tier(self) -> None:
        pacer = self.pacer(account_sites=("bank.example",))

        self.assertEqual(ACCOUNT_SITE_PACING, pacer.pacing_for("bank.example"))
        self.assertEqual(DEFAULT_SITE_PACING, pacer.pacing_for("example.com"))
        self.assertEqual(ACCOUNT_SITE_PACING, pacer.pacing_for("github.com"))


class DeadlineTests(PacerCase):
    async def test_a_gap_wait_beyond_the_deadline_fails_without_waiting(self) -> None:
        pacer = self.pacer()
        for _ in range(3):
            await self.navigate(pacer, "example.com")

        with self.assertRaises(PacingTimeout) as caught:
            await self.navigate(pacer, "example.com", timeout_ms=1_500)

        self.assertEqual(PACING_TIMEOUT, caught.exception.code)
        self.assertEqual(3, len(self.start_times("example.com")))

    async def test_a_gap_wait_within_the_deadline_completes(self) -> None:
        pacer = self.pacer()
        for _ in range(3):
            await self.navigate(pacer, "example.com")
        waiting = self.start(pacer, "example.com", timeout_ms=2_500)
        await settle()
        await self.clock.advance(2)
        await waiting

        self.assertEqual(4, len(self.start_times("example.com")))

    async def test_waiting_behind_an_in_flight_navigation_is_bounded_by_the_deadline(
        self,
    ) -> None:
        pacer = self.pacer()
        release = asyncio.Event()
        holder = self.start(pacer, "example.com", release=release)
        await settle()
        waiting = self.start(pacer, "example.com", timeout_ms=3_000)
        await settle()
        await self.clock.advance(2.9)
        self.assertFalse(waiting.done())
        await self.clock.advance(0.1)

        with self.assertRaises(PacingTimeout):
            await waiting
        self.assertEqual(1, len(self.start_times("example.com")))
        self.assertEqual([("example.com", 3000)], self.waits)

        release.set()
        await holder
        await asyncio.wait_for(self.navigate(pacer, "example.com"), 1)

    async def test_a_timed_out_waiter_does_not_consume_the_slot(self) -> None:
        pacer = self.pacer()
        release = asyncio.Event()
        holder = self.start(pacer, "example.com", release=release)
        await settle()
        waiting = self.start(pacer, "example.com", timeout_ms=1_000)
        await settle()
        await self.clock.advance(1)
        with self.assertRaises(PacingTimeout):
            await waiting

        release.set()
        await holder
        later = self.start(pacer, "example.com")
        await settle()
        self.assertTrue(later.done())


class BreakerRuleTests(unittest.TestCase):
    def test_only_challenges_the_tool_did_not_clear_open_the_breaker(self) -> None:
        opens = {
            outcome: opens_breaker(PageClass.CHALLENGE, outcome)
            for outcome in (None, *ChallengeOutcome)
        }

        self.assertEqual(
            {
                None: True,
                ChallengeOutcome.CLEARED_AUTOMATICALLY: False,
                ChallengeOutcome.CLEARED_BY_CLICK: False,
                ChallengeOutcome.UNRESOLVED: True,
            },
            opens,
        )

    def test_blocks_open_the_breaker_and_other_classes_do_not(self) -> None:
        self.assertEqual(
            {PageClass.BLOCKED},
            {
                page_class
                for page_class in PageClass
                if page_class is not PageClass.CHALLENGE
                and opens_breaker(page_class, None)
            },
        )


class BreakerTests(PacerCase):
    async def test_challenged_returns_the_breaker_in_force(self) -> None:
        pacer = self.pacer()

        first = pacer.challenged("example.com")
        repeated = pacer.challenged("example.com")

        self.assertEqual(
            SiteBreaker(1, EPOCH + BREAKER_INITIAL_COOLDOWN_SECONDS), first
        )
        self.assertEqual(first, repeated)

    async def test_a_challenge_opens_the_breaker_and_names_the_reopen_time(
        self,
    ) -> None:
        pacer = self.pacer()
        pacer.challenged("example.com")

        with self.assertRaises(SiteCoolingDown) as caught:
            await self.navigate(pacer, "example.com")

        self.assertEqual(SITE_COOLING_DOWN, caught.exception.code)
        reopens = datetime.fromtimestamp(
            EPOCH + BREAKER_INITIAL_COOLDOWN_SECONDS, UTC
        ).strftime("%Y-%m-%dT%H:%M:%SZ")
        self.assertEqual(
            f"example.com is cooling down after a block or challenge; "
            f"automated navigation reopens at {reopens}",
            caught.exception.detail,
        )
        self.assertNotIn("\n", caught.exception.detail)
        self.assertEqual([], self.starts)

    async def test_the_breaker_is_per_site(self) -> None:
        pacer = self.pacer()
        pacer.challenged("example.com")

        await self.navigate(pacer, "example.org")

    async def test_the_site_reopens_when_the_cooldown_ends(self) -> None:
        pacer = self.pacer()
        pacer.challenged("example.com")
        await self.clock.advance(BREAKER_INITIAL_COOLDOWN_SECONDS - 1)
        with self.assertRaises(SiteCoolingDown):
            await self.navigate(pacer, "example.com")
        await self.clock.advance(1)

        await self.navigate(pacer, "example.com")
        self.assertEqual((), pacer.open_cooldowns())

    def challenge_cooldown(self, pacer: SitePacer, site: str) -> int:
        pacer.challenged(site)
        return self.breakers[-1][1].reopens_at - (EPOCH + math.ceil(self.clock.now))

    async def test_each_repeat_doubles_the_cooldown(self) -> None:
        pacer = self.pacer()
        cooldowns = []
        for _ in range(4):
            cooldowns.append(self.challenge_cooldown(pacer, "example.com"))
            await self.clock.advance(cooldowns[-1])

        self.assertEqual([600, 1200, 2400, 4800], cooldowns)
        self.assertEqual([1, 2, 3, 4], [item[1].level for item in self.breakers])

    async def test_the_cooldown_stops_doubling_at_twenty_four_hours(self) -> None:
        pacer = self.pacer()
        cooldowns = []
        for _ in range(12):
            cooldowns.append(self.challenge_cooldown(pacer, "example.com"))
            await self.clock.advance(cooldowns[-1])

        self.assertEqual(
            [600, 1200, 2400, 4800, 9600, 19200, 38400, 76800] + [DAY] * 4, cooldowns
        )

    async def test_a_day_without_a_challenge_after_reopening_resets_the_level(
        self,
    ) -> None:
        pacer = self.pacer()
        self.challenge_cooldown(pacer, "example.com")
        await self.clock.advance(600)
        self.challenge_cooldown(pacer, "example.com")
        await self.clock.advance(1200 + DAY - 1)
        self.challenge_cooldown(pacer, "example.com")
        self.assertEqual(3, self.breakers[-1][1].level)

        await self.clock.advance(2400 + DAY)
        self.assertEqual(600, self.challenge_cooldown(pacer, "example.com"))
        self.assertEqual(1, self.breakers[-1][1].level)

    async def test_a_challenge_while_cooling_down_does_not_escalate(self) -> None:
        pacer = self.pacer()
        pacer.challenged("example.com")
        await self.clock.advance(60)
        pacer.challenged("example.com")

        self.assertEqual(1, len(self.breakers))

    async def test_open_cooldowns_list_only_unexpired_breakers(self) -> None:
        pacer = self.pacer()
        pacer.challenged("b.example")
        await self.clock.advance(300)
        pacer.challenged("a.example")
        self.assertEqual(
            ["a.example", "b.example"], [site for site, _ in pacer.open_cooldowns()]
        )
        await self.clock.advance(300)

        self.assertEqual(["a.example"], [site for site, _ in pacer.open_cooldowns()])

    async def test_restored_breakers_keep_blocking_and_escalating(self) -> None:
        first = self.pacer()
        first.challenged("example.com")
        saved = dict(self.breakers)
        await self.clock.advance(60)

        restarted = self.pacer()
        restarted.restore(saved)
        with self.assertRaises(SiteCoolingDown):
            await self.navigate(restarted, "example.com")

        await self.clock.advance(600)
        restarted.challenged("example.com")
        self.assertEqual(2, self.breakers[-1][1].level)

    async def test_a_breaker_opened_while_waiting_stops_the_navigation(self) -> None:
        pacer = self.pacer()
        release = asyncio.Event()
        holder = self.start(pacer, "example.com", release=release)
        await settle()
        waiting = self.start(pacer, "example.com")
        await settle()
        pacer.challenged("example.com")
        release.set()
        await holder

        with self.assertRaises(SiteCoolingDown):
            await waiting
        self.assertEqual(1, len(self.start_times("example.com")))

    async def test_local_sites_can_open_the_breaker(self) -> None:
        pacer = self.pacer()
        pacer.challenged(LOOPBACK_SITE)

        with self.assertRaises(SiteCoolingDown):
            await self.navigate(pacer, LOOPBACK_SITE)


class RefusalTests(PacerCase):
    async def test_a_refused_site_stops_every_navigation_with_its_own_error(
        self,
    ) -> None:
        pacer = self.pacer()
        pacer.refused("example.com")

        with self.assertRaises(SiteRefusesAgents) as raised:
            await self.navigate(pacer, "example.com")
        with self.assertRaises(SiteRefusesAgents):
            pacer.ensure_open("example.com")
        await self.navigate(pacer, "example.org")

        self.assertEqual(SITE_REFUSES_AGENTS, raised.exception.code)
        self.assertEqual(
            "example.com refuses AI agents acting for a user, so live-web will "
            "not continue there; tell the user",
            raised.exception.detail,
        )
        self.assertEqual(["example.org"], [site for site, _ in self.starts])

    async def test_a_refusal_outlasts_any_cooldown_and_opens_no_breaker(
        self,
    ) -> None:
        pacer = self.pacer()
        pacer.refused("example.com")

        await self.clock.advance(365 * DAY)

        with self.assertRaises(SiteRefusesAgents):
            await self.navigate(pacer, "example.com")
        self.assertEqual([], self.breakers)
        self.assertEqual((), pacer.open_cooldowns())

    async def test_a_refusal_is_reported_once_with_its_domain_and_time(
        self,
    ) -> None:
        pacer = self.pacer()
        pacer.refused("example.com")
        await self.clock.advance(60)
        pacer.refused("example.com")

        self.assertEqual([("example.com", EPOCH)], self.refusals)
        self.assertEqual((("example.com", EPOCH),), pacer.refusals())

    async def test_a_refusal_beats_a_cooldown_on_the_same_site(self) -> None:
        pacer = self.pacer()
        pacer.challenged("example.com")
        pacer.refused("example.com")

        with self.assertRaises(SiteRefusesAgents):
            await self.navigate(pacer, "example.com")

    async def test_restored_refusals_keep_stopping_navigation(self) -> None:
        self.pacer().refused("example.com")

        restarted = self.pacer()
        restarted.restore({}, dict(self.refusals))

        with self.assertRaises(SiteRefusesAgents):
            await self.navigate(restarted, "example.com")

    async def test_a_refusal_found_while_waiting_stops_the_navigation(self) -> None:
        pacer = self.pacer()
        release = asyncio.Event()
        holder = self.start(pacer, "example.com", release=release)
        await settle()
        waiting = self.start(pacer, "example.com")
        await settle()
        pacer.refused("example.com")
        release.set()
        await holder

        with self.assertRaises(SiteRefusesAgents):
            await waiting

    def test_a_refusal_does_not_open_the_breaker(self) -> None:
        self.assertFalse(opens_breaker(PageClass.REFUSED, None))


if __name__ == "__main__":
    unittest.main()
