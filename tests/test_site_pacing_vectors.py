from __future__ import annotations

import asyncio
import json
import os
import unittest
from dataclasses import dataclass
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import Final

from betake.controllable_clock import ControllableClock
from betake.page_classifier import LOOPBACK_SITE, ChallengeOutcome, PageClass
from betake.protocol.clock import AdvanceClock
from betake.protocol.errors import ProtocolError
from betake.registry import (
    ACCOUNT_SITE_PACING,
    ACCOUNT_TIER_SITES,
    BREAKER_INITIAL_COOLDOWN_SECONDS,
    BREAKER_MAX_COOLDOWN_SECONDS,
    BREAKER_RESET_SECONDS,
    DEFAULT_SITE_PACING,
    SitePacing,
)
from betake.site_pacing import (
    PACING_GRACE_MS,
    UNPACED_SITES,
    PacingTimeout,
    SiteBlocked,
    SiteBreaker,
    SiteCoolingDown,
    SitePacer,
    cooldown_seconds,
    format_reopen_time,
    opens_breaker,
)
from tests import test_site_pacing

VECTORS_DIRECTORY: Final = (
    Path(__file__).resolve().parents[1] / "fixtures" / "core" / "site-pacing"
)
WRITE_VARIABLE: Final = "BETAKE_WRITE_SITE_PACING_VECTORS"
UNIX_EPOCH: Final = datetime(1970, 1, 1, tzinfo=UTC)
SECOND: Final = 1_000_000
DAY: Final = 86_400 * SECOND
EPOCH: Final = test_site_pacing.EPOCH
EPOCH_US: Final = EPOCH * SECOND
BEYOND_EXACT_FLOAT_US: Final = 11_091_891_810_000_001
BEYOND_EXACT_MONOTONIC_US: Final = 2**53 + 1
LAST_DAY_US: Final = 253_402_300_099 * SECOND
SETTLE_PASSES: Final = 100

type Step = dict[str, object]


@dataclass(frozen=True)
class Script:
    name: str
    covers: tuple[str, ...]
    steps: tuple[Step, ...]
    account_sites: tuple[str, ...] = ()
    wall_epoch_us: int = EPOCH_US


def navigate(
    nav: str,
    site: str = "example.com",
    *,
    timeout_ms: int = 30_000,
    hold: bool = False,
) -> Step:
    return {
        "do": "navigate",
        "nav": nav,
        "site": site,
        "timeout_ms": timeout_ms,
        "hold": hold,
    }


def release(nav: str) -> Step:
    return {"do": "release", "nav": nav}


def fail(nav: str) -> Step:
    return {"do": "fail", "nav": nav}


def cancel(nav: str) -> Step:
    return {"do": "cancel", "nav": nav}


def advance(to_us: int) -> Step:
    return {"do": "advance", "to_us": to_us}


def challenged(site: str = "example.com") -> Step:
    return {"do": "challenged", "site": site}


def ensure_open(site: str = "example.com") -> Step:
    return {"do": "ensure_open", "site": site}


def restart() -> Step:
    return {"do": "restart"}


def restore(*breakers: tuple[str, int, int]) -> Step:
    return {"do": "restore", "breakers": [list(breaker) for breaker in breakers]}


def pacing_for(site: str) -> Step:
    return {"do": "pacing_for", "site": site}


def burst(site: str, count: int, first: int = 0) -> tuple[Step, ...]:
    return tuple(navigate(f"n{first + index}", site) for index in range(count))


def escalation(rounds: int) -> tuple[Step, ...]:
    steps: list[Step] = []
    now = 0
    for level in range(1, rounds + 1):
        steps.append(challenged())
        now += cooldown_seconds(min(level, 9)) * SECOND
        steps.append(advance(now))
    return tuple(steps)


def case(name: str) -> tuple[str, ...]:
    return (name,)


SCRIPTS: Final[tuple[Script, ...]] = (
    Script(
        "default tier allows a burst then spaces starts by the gap",
        case(
            "PerSiteLimitTests."
            "test_default_tier_allows_a_burst_then_spaces_starts_by_the_gap"
        ),
        (
            *burst("example.com", 5),
            advance(1_500_000),
            advance(2_000_000),
            advance(4_000_000),
        ),
    ),
    Script(
        "an idle site regains its burst allowance",
        case("PerSiteLimitTests.test_an_idle_site_regains_its_burst_allowance"),
        (*burst("example.com", 3), advance(60 * SECOND), *burst("example.com", 3, 3)),
    ),
    Script(
        "sites are paced independently",
        case("PerSiteLimitTests.test_sites_are_paced_independently"),
        (*burst("example.com", 3), navigate("other", "example.org")),
    ),
    Script(
        "one navigation per site is in flight at a time",
        case("PerSiteLimitTests.test_one_navigation_per_site_is_in_flight_at_a_time"),
        (
            navigate("first", hold=True),
            navigate("second"),
            navigate("elsewhere", "example.org", hold=True),
            release("first"),
            cancel("elsewhere"),
        ),
    ),
    Script(
        "a failed navigation frees the slot",
        case("PerSiteLimitTests.test_a_failed_navigation_frees_the_slot"),
        (navigate("failing", hold=True), fail("failing"), navigate("next")),
    ),
    Script(
        "waiting for a slot is reported",
        case("PerSiteLimitTests.test_waiting_for_a_slot_is_reported"),
        (*burst("example.com", 4), advance(2 * SECOND)),
    ),
    Script(
        "a navigation that starts at once reports no wait",
        case("PerSiteLimitTests.test_a_navigation_that_starts_at_once_reports_no_wait"),
        (
            navigate("n0"),
            advance(5_000),
            navigate("n1"),
            advance(10_000),
            navigate("n2"),
        ),
    ),
    Script(
        "local sites are not paced",
        case("PerSiteLimitTests.test_local_sites_are_not_paced"),
        burst(LOOPBACK_SITE, 10),
    ),
    Script(
        "account sites use the account limits",
        case("AccountTierTests.test_account_sites_use_the_account_limits"),
        (*burst("github.com", 4), advance(5 * SECOND), advance(10 * SECOND)),
    ),
    Script(
        "operator can extend the account tier",
        case("AccountTierTests.test_operator_can_extend_the_account_tier"),
        (
            pacing_for("bank.example"),
            pacing_for("example.com"),
            pacing_for("github.com"),
            *burst("bank.example", 3),
            advance(5 * SECOND),
        ),
        account_sites=("bank.example",),
    ),
    Script(
        "a gap wait beyond the deadline fails without waiting",
        case("DeadlineTests.test_a_gap_wait_beyond_the_deadline_fails_without_waiting"),
        (*burst("example.com", 3), navigate("late", timeout_ms=1_500)),
    ),
    Script(
        "a gap wait within the deadline completes",
        case("DeadlineTests.test_a_gap_wait_within_the_deadline_completes"),
        (
            *burst("example.com", 3),
            navigate("waiting", timeout_ms=2_500),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "waiting behind an in-flight navigation is bounded by the deadline",
        case(
            "DeadlineTests."
            "test_waiting_behind_an_in_flight_navigation_is_bounded_by_the_deadline"
        ),
        (
            navigate("holder", hold=True),
            navigate("waiting", timeout_ms=3_000),
            advance(2_900_000),
            advance(3_000_000),
            release("holder"),
            navigate("later"),
        ),
    ),
    Script(
        "a timed out waiter does not consume the slot",
        case("DeadlineTests.test_a_timed_out_waiter_does_not_consume_the_slot"),
        (
            navigate("holder", hold=True),
            navigate("waiting", timeout_ms=1_000),
            advance(SECOND),
            release("holder"),
            navigate("later"),
        ),
    ),
    Script(
        "challenged returns the breaker in force",
        case("BreakerTests.test_challenged_returns_the_breaker_in_force"),
        (challenged(), challenged()),
    ),
    Script(
        "a challenge opens the breaker and names the reopen time",
        case(
            "BreakerTests.test_a_challenge_opens_the_breaker_and_names_the_reopen_time"
        ),
        (challenged(), navigate("blocked"), ensure_open()),
    ),
    Script(
        "the breaker is per site",
        case("BreakerTests.test_the_breaker_is_per_site"),
        (challenged(), navigate("other", "example.org"), ensure_open("example.org")),
    ),
    Script(
        "the site reopens when the cooldown ends",
        case("BreakerTests.test_the_site_reopens_when_the_cooldown_ends"),
        (
            challenged(),
            advance((BREAKER_INITIAL_COOLDOWN_SECONDS - 1) * SECOND),
            navigate("early"),
            advance(BREAKER_INITIAL_COOLDOWN_SECONDS * SECOND),
            navigate("reopened"),
        ),
    ),
    Script(
        "each repeat doubles the cooldown",
        case("BreakerTests.test_each_repeat_doubles_the_cooldown"),
        escalation(4),
    ),
    Script(
        "the cooldown stops doubling at twenty four hours",
        case("BreakerTests.test_the_cooldown_stops_doubling_at_twenty_four_hours"),
        escalation(12),
    ),
    Script(
        "a day without a challenge after reopening resets the level",
        case(
            "BreakerTests."
            "test_a_day_without_a_challenge_after_reopening_resets_the_level"
        ),
        (
            challenged(),
            advance(600 * SECOND),
            challenged(),
            advance(1_800 * SECOND + DAY - SECOND),
            challenged(),
            advance(1_800 * SECOND + DAY - SECOND + 2_400 * SECOND + DAY),
            challenged(),
        ),
    ),
    Script(
        "a challenge while cooling down does not escalate",
        case("BreakerTests.test_a_challenge_while_cooling_down_does_not_escalate"),
        (challenged(), advance(60 * SECOND), challenged()),
    ),
    Script(
        "open cooldowns list only unexpired breakers",
        case("BreakerTests.test_open_cooldowns_list_only_unexpired_breakers"),
        (
            challenged("b.example"),
            advance(300 * SECOND),
            challenged("a.example"),
            advance(600 * SECOND),
        ),
    ),
    Script(
        "restored breakers keep blocking and escalating",
        case("BreakerTests.test_restored_breakers_keep_blocking_and_escalating"),
        (
            challenged(),
            advance(60 * SECOND),
            restart(),
            navigate("before-restore"),
            restore(("example.com", 1, EPOCH + 600)),
            navigate("restored"),
            advance(660 * SECOND),
            challenged(),
        ),
    ),
    Script(
        "a breaker opened while waiting stops the navigation",
        case("BreakerTests.test_a_breaker_opened_while_waiting_stops_the_navigation"),
        (
            navigate("holder", hold=True),
            navigate("waiting"),
            challenged(),
            release("holder"),
        ),
    ),
    Script(
        "local sites can open the breaker",
        case("BreakerTests.test_local_sites_can_open_the_breaker"),
        (challenged(LOOPBACK_SITE), navigate("local", LOOPBACK_SITE)),
    ),
    Script(
        "boundary: a gap start the float sum puts past the microsecond wakes "
        "at its rounded microsecond",
        (),
        (
            navigate("n0"),
            advance(100_000),
            *burst("example.com", 3, 1),
            advance(1_999_999),
            advance(2_000_000),
            navigate("n4"),
            advance(3_999_999),
            advance(4_000_000),
            advance(4_000_001),
        ),
    ),
    Script(
        "boundary: a deadline the float gap start overshoots",
        (),
        (
            navigate("n0"),
            advance(100_000),
            *burst("example.com", 2, 1),
            navigate("short", timeout_ms=1_901),
            navigate("enough", timeout_ms=1_902),
            advance(2_000_001),
        ),
    ),
    Script(
        "boundary: a gap start equal to the deadline goes",
        (),
        (
            *burst("example.com", 3),
            navigate("refused", timeout_ms=2_000),
            navigate("equal", timeout_ms=2_001),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: a deadline fires at its exact microsecond",
        (),
        (
            navigate("holder", hold=True),
            navigate("waiting", timeout_ms=1_001),
            advance(SECOND),
            release("holder"),
            navigate("late-holder", hold=True),
            navigate("late", timeout_ms=1_001),
            advance(SECOND + 999_999),
            release("late-holder"),
        ),
    ),
    Script(
        "boundary: reported waits round as Python's float round does",
        (),
        (
            advance(8),
            navigate("holder-a", hold=True),
            navigate("three-and-a-half", "example.com"),
            advance(3_508),
            release("holder-a"),
            advance(10 * SECOND + 658),
            navigate("holder-b", "example.org", hold=True),
            navigate("two-and-a-half", "example.org"),
            advance(10 * SECOND + 3_158),
            release("holder-b"),
            advance(20 * SECOND),
            navigate("holder-c", "example.net", hold=True),
            navigate("half", "example.net"),
            advance(20 * SECOND + 500),
            release("holder-c"),
        ),
    ),
    Script(
        "boundary: a cancelled waiter reports its wait and frees its place",
        (),
        (
            navigate("holder", hold=True),
            navigate("cancelled"),
            navigate("next"),
            advance(1_250_000),
            cancel("cancelled"),
            release("holder"),
            *burst("example.com", 1, 4),
            navigate("spacing"),
            advance(1_750_000),
            cancel("spacing"),
            navigate("after"),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: a breaker opened during the gap wait stops the navigation",
        (),
        (
            *burst("example.com", 3),
            navigate("spacing"),
            navigate("queued"),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: queued deadlines due with a breaker-stopped gap wait fire "
        "between handoffs",
        (),
        (
            *burst("example.com", 3),
            navigate("spacing"),
            navigate("first", timeout_ms=2_001),
            navigate("second", timeout_ms=2_001),
            navigate("third", timeout_ms=2_001),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: deadlines queued before a breaker-stopped gap wait began "
        "fire a handoff sooner",
        (),
        (
            *burst("example.com", 2),
            navigate("holder", hold=True),
            navigate("spacing"),
            navigate("first", timeout_ms=2_001),
            navigate("second", timeout_ms=2_001),
            navigate("third", timeout_ms=2_001),
            release("holder"),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: staggered waits stopped by a breaker as their deadlines fire "
        "report in event-loop order",
        (),
        (
            *burst("example.com", 3),
            navigate("spacing"),
            advance(125_000),
            navigate("first", timeout_ms=1_876),
            advance(250_000),
            navigate("second", timeout_ms=1_751),
            advance(500_000),
            navigate("third", timeout_ms=1_501),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: staggered waits queued around the start of a breaker-stopped "
        "gap wait report in event-loop order",
        (),
        (
            *burst("example.com", 2),
            navigate("holder", hold=True),
            navigate("spacing"),
            advance(125_000),
            navigate("first", timeout_ms=1_876),
            advance(250_000),
            navigate("second", timeout_ms=1_751),
            advance(500_000),
            release("holder"),
            advance(625_000),
            navigate("third", timeout_ms=1_376),
            advance(750_000),
            navigate("fourth", timeout_ms=1_251),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: a handed gap wait whose own deadline fires as a breaker stops "
        "it reports after only the second handoff's deadline",
        (),
        (
            *burst("example.com", 2),
            navigate("holder", hold=True),
            navigate("spacing", timeout_ms=2_001),
            advance(125_000),
            navigate("first", timeout_ms=1_876),
            advance(250_000),
            navigate("second", timeout_ms=1_751),
            advance(500_000),
            release("holder"),
            advance(625_000),
            navigate("third", timeout_ms=1_376),
            advance(750_000),
            navigate("fourth", timeout_ms=1_251),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: a gap wait begun on arrival whose own deadline fires as a "
        "breaker stops it reports after the gap handoff's deadline",
        (),
        (
            *burst("example.com", 3),
            navigate("spacing", timeout_ms=2_001),
            advance(125_000),
            navigate("first"),
            advance(250_000),
            navigate("second"),
            advance(375_000),
            navigate("third", timeout_ms=1_626),
            advance(SECOND),
            challenged(),
            advance(2 * SECOND),
        ),
    ),
    Script(
        "boundary: a monotonic clock past exact float microseconds wakes "
        "at Python's microsecond",
        (),
        (
            advance(BEYOND_EXACT_MONOTONIC_US),
            *burst("example.com", 4),
            advance(BEYOND_EXACT_MONOTONIC_US + 2 * SECOND),
            advance(BEYOND_EXACT_MONOTONIC_US + 2 * SECOND + 1),
        ),
    ),
    Script(
        "boundary: the wall clock rounds up to the next whole second",
        (),
        (
            challenged(),
            advance(600 * SECOND - 1),
            ensure_open(),
            advance(600 * SECOND),
            ensure_open(),
            challenged("example.org"),
        ),
        wall_epoch_us=EPOCH_US + 1,
    ),
    Script(
        "boundary: a level resets only a full day after reopening",
        (),
        (
            challenged(),
            advance(600 * SECOND + DAY - SECOND),
            challenged(),
            advance(1_800 * SECOND + 2 * DAY - SECOND - 1),
            challenged(),
        ),
    ),
    Script(
        "boundary: a wall clock past exact float microseconds",
        (),
        (
            challenged(),
            navigate("blocked"),
            advance(600 * SECOND - 1),
            ensure_open(),
            advance(600 * SECOND),
            ensure_open(),
        ),
        wall_epoch_us=BEYOND_EXACT_FLOAT_US,
    ),
    Script(
        "boundary: a reopen time in the last representable year",
        (),
        (challenged(), ensure_open()),
        wall_epoch_us=LAST_DAY_US,
    ),
    Script(
        "boundary: restored breakers replace the ones held",
        (),
        (
            challenged("a.example"),
            restore(("b.example", 9, EPOCH + 30), ("c.example", 3, EPOCH - 10)),
            ensure_open("a.example"),
            challenged("b.example"),
            challenged("c.example"),
            advance(31 * SECOND),
            challenged("b.example"),
        ),
    ),
)

RULE_COVERS: Final = {
    "account_tier_sites": (
        "AccountTierTests.test_registry_lists_only_registrable_names",
        "AccountTierTests.test_registry_names_the_major_sign_in_sites",
    ),
    "pacing": ("AccountTierTests.test_account_tier_is_stricter_than_the_default",),
    "opens_breaker": (
        "BreakerRuleTests.test_only_challenges_the_tool_did_not_clear_open_the_breaker",
        "BreakerRuleTests.test_blocks_open_the_breaker_and_other_classes_do_not",
    ),
}
COOLDOWN_LEVELS: Final = (*range(1, 13), 31, 32, 33, 63, 64, 65, 200)
REOPEN_TIMES: Final = (
    -30_610_224_000,
    -1,
    0,
    951_782_400,
    951_868_799,
    1_709_164_800,
    EPOCH,
    EPOCH + 600,
    4_107_542_399,
    4_107_542_400,
    4_107_628_800,
    13_574_563_200,
    253_402_300_799,
)
REFUSAL_SITES: Final = ("example.com", LOOPBACK_SITE, "bücher.example")


class NavigationFailed(Exception):
    pass


def pacing_object(pacing: SitePacing) -> dict[str, object]:
    return {"min_gap_seconds": pacing.min_gap_seconds, "burst": pacing.burst}


def refusal_object(error: ProtocolError) -> dict[str, object]:
    return {"code": error.code, "detail": error.detail}


class ScriptRun:
    def __init__(self, script: Script) -> None:
        self._script = script
        self._clock = ControllableClock(
            UNIX_EPOCH + timedelta(microseconds=script.wall_epoch_us)
        )
        self._now_us = 0
        self._pacer = self._new_pacer()
        self._tasks: dict[str, asyncio.Task[None]] = {}
        self._releases: dict[str, asyncio.Future[bool]] = {}
        self._navigating: set[str] = set()
        self._started: list[str] = []
        self._refused: list[dict[str, object]] = []
        self._waits: list[list[object]] = []
        self._persisted: list[list[object]] = []

    def _new_pacer(self) -> SitePacer:
        return SitePacer(
            self._clock,
            self._clock.now,
            account_sites=self._script.account_sites,
            on_breaker=lambda site, breaker: self._persisted.append(
                [site, breaker.level, breaker.reopens_at]
            ),
            on_wait=lambda site, wait_ms: self._waits.append([site, wait_ms]),
        )

    async def run(self) -> list[Step]:
        recorded = [await self._apply(step) for step in self._script.steps]
        for task in self._tasks.values():
            task.cancel()
        await asyncio.gather(*self._tasks.values(), return_exceptions=True)
        return recorded

    async def _navigation(
        self, nav: str, site: str, timeout_ms: int, hold: bool
    ) -> None:
        try:
            async with self._pacer.navigation(site, timeout_ms):
                self._started.append(nav)
                self._navigating.add(nav)
                try:
                    if hold and not await self._releases[nav]:
                        raise NavigationFailed
                finally:
                    self._navigating.discard(nav)
        except ProtocolError as error:
            self._refused.append({"nav": nav, **refusal_object(error)})
        except NavigationFailed:
            pass

    async def _apply(self, step: Step) -> Step:
        self._started.clear()
        self._refused.clear()
        self._waits.clear()
        self._persisted.clear()
        result = await self._act(step)
        for _ in range(SETTLE_PASSES):
            await asyncio.sleep(0)
        waiting = sorted(
            nav
            for nav, task in self._tasks.items()
            if not task.done() and nav not in self._navigating
        )
        expect = {
            "result": result,
            "started": list(self._started),
            "refused": sorted(self._refused, key=lambda refusal: str(refusal["nav"])),
            "waits": list(self._waits),
            "persisted": list(self._persisted),
            "waiting": waiting,
            "navigating": sorted(self._navigating),
            "cooldowns": [
                [site, breaker.level, breaker.reopens_at]
                for site, breaker in self._pacer.open_cooldowns()
            ],
        }
        return {
            **step,
            "expect": {key: value for key, value in expect.items() if value},
        }

    async def _act(self, step: Step) -> object:
        action = step["do"]
        if action == "navigate":
            nav = str(step["nav"])
            self._releases[nav] = asyncio.get_running_loop().create_future()
            timeout_ms = step["timeout_ms"]
            assert isinstance(timeout_ms, int)
            self._tasks[nav] = asyncio.ensure_future(
                self._navigation(
                    nav, str(step["site"]), timeout_ms, step["hold"] is True
                )
            )
        elif action in ("release", "fail"):
            self._releases[str(step["nav"])].set_result(action == "release")
        elif action == "cancel":
            self._tasks[str(step["nav"])].cancel()
        elif action == "advance":
            to_us = step["to_us"]
            assert isinstance(to_us, int)
            await self._clock.answer(AdvanceClock(us=to_us - self._now_us))
            self._now_us = to_us
        elif action == "challenged":
            breaker = self._pacer.challenged(str(step["site"]))
            return [breaker.level, breaker.reopens_at]
        elif action == "ensure_open":
            try:
                self._pacer.ensure_open(str(step["site"]))
            except ProtocolError as error:
                return refusal_object(error)
        elif action == "restart":
            self._pacer = self._new_pacer()
        elif action == "restore":
            rows = step["breakers"]
            assert isinstance(rows, list)
            self._pacer.restore(
                {
                    site: SiteBreaker(level, reopens_at)
                    for site, level, reopens_at in rows
                }
            )
        elif action == "pacing_for":
            return pacing_object(self._pacer.pacing_for(str(step["site"])))
        else:
            raise AssertionError(f"unknown action {action}")
        return None


def run_script(script: Script) -> dict[str, object]:
    return {
        "name": script.name,
        "covers": list(script.covers),
        "account_sites": list(script.account_sites),
        "wall_epoch_us": script.wall_epoch_us,
        "steps": asyncio.run(ScriptRun(script).run()),
    }


def refusals() -> list[dict[str, object]]:
    recorded: list[dict[str, object]] = []
    for site in REFUSAL_SITES:
        for reopens_at in (EPOCH + 600, 253_402_300_799):
            for refusal, error in (
                ("cooling_down", SiteCoolingDown(site, reopens_at)),
                (
                    "cooled_by_this_load",
                    SiteCoolingDown(site, reopens_at, caused_by_this_load=True),
                ),
                ("blocked", SiteBlocked(site, reopens_at)),
            ):
                recorded.append(
                    {
                        "refusal": refusal,
                        "site": site,
                        "reopens_at": reopens_at,
                        **refusal_object(error),
                    }
                )
        recorded.append(
            {
                "refusal": "pacing_timeout",
                "site": site,
                **refusal_object(PacingTimeout(site)),
            }
        )
    return recorded


def rules() -> dict[str, object]:
    return {
        "covers": {name: list(tests) for name, tests in RULE_COVERS.items()},
        "pacing": {
            "default": pacing_object(DEFAULT_SITE_PACING),
            "account": pacing_object(ACCOUNT_SITE_PACING),
        },
        "account_tier_sites": sorted(ACCOUNT_TIER_SITES),
        "unpaced_sites": sorted(UNPACED_SITES),
        "pacing_grace_ms": PACING_GRACE_MS,
        "breaker_initial_cooldown_seconds": BREAKER_INITIAL_COOLDOWN_SECONDS,
        "breaker_max_cooldown_seconds": BREAKER_MAX_COOLDOWN_SECONDS,
        "breaker_reset_seconds": BREAKER_RESET_SECONDS,
        "cooldown_seconds": [
            [level, cooldown_seconds(level)] for level in COOLDOWN_LEVELS
        ],
        "opens_breaker": [
            {
                "page_class": page_class.value,
                "challenge_outcome": None if outcome is None else outcome.value,
                "opens": opens_breaker(page_class, outcome),
            }
            for page_class in PageClass
            for outcome in (None, *ChallengeOutcome)
        ],
        "reopen_times": [
            [seconds, format_reopen_time(seconds)] for seconds in REOPEN_TIMES
        ],
        "refusals": refusals(),
    }


def rendered() -> dict[str, str]:
    return {
        "rules.json": json.dumps(rules(), indent=2, ensure_ascii=False) + "\n",
        "scripts.json": json.dumps(
            [run_script(script) for script in SCRIPTS], indent=2, ensure_ascii=False
        )
        + "\n",
    }


def pacing_cases() -> set[str]:
    return {
        test.id().removeprefix(f"{test_site_pacing.__name__}.")
        for suite in unittest.TestLoader().loadTestsFromModule(test_site_pacing)
        if isinstance(suite, unittest.TestSuite)
        for test in suite
        if isinstance(test, unittest.TestCase)
    }


class SitePacingVectorTests(unittest.TestCase):
    def test_the_recorded_vectors_are_what_the_python_pacer_produces(self) -> None:
        files = rendered()
        if os.environ.get(WRITE_VARIABLE) == "1":
            VECTORS_DIRECTORY.mkdir(parents=True, exist_ok=True)
            for name, text in files.items():
                (VECTORS_DIRECTORY / name).write_text(text, encoding="utf-8")
        for name, text in files.items():
            with self.subTest(file=name):
                self.assertEqual(
                    text,
                    (VECTORS_DIRECTORY / name).read_text(encoding="utf-8"),
                    f"rewrite them with {WRITE_VARIABLE}=1 devenv shell -- uv run "
                    "python -m unittest tests.test_site_pacing_vectors",
                )

    def test_every_case_of_the_pacing_tests_has_a_vector(self) -> None:
        covered = [name for script in SCRIPTS for name in script.covers] + [
            name for tests in RULE_COVERS.values() for name in tests
        ]

        self.assertEqual(len(covered), len(set(covered)))
        self.assertEqual(pacing_cases(), set(covered))

    def test_script_names_are_unique(self) -> None:
        names = [script.name for script in SCRIPTS]

        self.assertEqual(len(names), len(set(names)))


if __name__ == "__main__":
    unittest.main()
