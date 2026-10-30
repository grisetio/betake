from __future__ import annotations

import asyncio
import math
from collections.abc import AsyncIterator, Callable, Iterable, Mapping
from contextlib import asynccontextmanager
from dataclasses import dataclass
from datetime import UTC, datetime
from typing import Final

from .deadlines import Deadline, DeadlineClock, DeadlineExpired
from .page_classifier import (
    CLEARED_OUTCOMES,
    LOOPBACK_SITE,
    PRIVATE_SITE,
    ChallengeOutcome,
    PageClass,
)
from .protocol.errors import (
    PACING_TIMEOUT,
    SITE_BLOCKED,
    SITE_COOLING_DOWN,
    SITE_REFUSES_AGENTS,
    ProtocolError,
)
from .registry import (
    ACCOUNT_SITE_PACING,
    ACCOUNT_TIER_SITES,
    BREAKER_INITIAL_COOLDOWN_SECONDS,
    BREAKER_MAX_COOLDOWN_SECONDS,
    BREAKER_RESET_SECONDS,
    DEFAULT_SITE_PACING,
    SitePacing,
)

BREAKER_CLASSES: Final[frozenset[PageClass]] = frozenset(
    {PageClass.CHALLENGE, PageClass.BLOCKED}
)
UNPACED_SITES: Final[frozenset[str]] = frozenset({LOOPBACK_SITE, PRIVATE_SITE})
PACING_GRACE_MS: Final[int] = 1
_LEVEL_CEILING: Final[int] = (
    math.ceil(
        math.log2(BREAKER_MAX_COOLDOWN_SECONDS / BREAKER_INITIAL_COOLDOWN_SECONDS)
    )
    + 1
)


@dataclass(frozen=True, slots=True)
class SiteBreaker:
    level: int
    reopens_at: int


def opens_breaker(
    page_class: PageClass, challenge_outcome: ChallengeOutcome | None
) -> bool:
    if page_class is PageClass.CHALLENGE:
        return challenge_outcome not in CLEARED_OUTCOMES
    return page_class in BREAKER_CLASSES


def cooldown_seconds(level: int) -> int:
    return min(
        BREAKER_MAX_COOLDOWN_SECONDS,
        BREAKER_INITIAL_COOLDOWN_SECONDS * 2 ** (level - 1),
    )


def format_reopen_time(reopens_at: int) -> str:
    return datetime.fromtimestamp(reopens_at, UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


class SiteCoolingDown(ProtocolError):
    def __init__(
        self, site: str, reopens_at: int, *, caused_by_this_load: bool = False
    ) -> None:
        cause = (
            "blocked or challenged this load"
            if caused_by_this_load
            else "is cooling down after a block or challenge"
        )
        super().__init__(
            SITE_COOLING_DOWN,
            f"{site} {cause}; automated navigation reopens at "
            f"{format_reopen_time(reopens_at)}",
        )
        self.site = site
        self.reopens_at = reopens_at


class SiteBlocked(ProtocolError):
    def __init__(self, site: str, reopens_at: int) -> None:
        super().__init__(
            SITE_BLOCKED,
            f"{site} blocked this load and offers nothing to solve; "
            f"automated navigation reopens at {format_reopen_time(reopens_at)}",
        )
        self.site = site
        self.reopens_at = reopens_at


class SiteRefusesAgents(ProtocolError):
    def __init__(self, site: str) -> None:
        super().__init__(
            SITE_REFUSES_AGENTS,
            f"{site} refuses AI agents acting for a user, so live-web will "
            "not continue there; tell the user",
        )
        self.site = site


class PacingTimeout(ProtocolError):
    def __init__(self, site: str) -> None:
        super().__init__(
            PACING_TIMEOUT,
            f"{site} navigation pacing would outlast the request deadline",
        )
        self.site = site


class _SiteState:
    __slots__ = ("lock", "occupants", "tokens", "updated")

    def __init__(self, tokens: float, updated: float) -> None:
        self.lock = asyncio.Lock()
        self.occupants = 0
        self.tokens = tokens
        self.updated = updated


@dataclass(slots=True)
class _Arrival:
    at: float
    held: bool


class SitePacer:
    def __init__(
        self,
        clock: DeadlineClock,
        wall_clock: Callable[[], datetime],
        *,
        account_sites: Iterable[str] = (),
        on_breaker: Callable[[str, SiteBreaker], None] = lambda site, breaker: None,
        on_refusal: Callable[[str, int], None] = lambda site, refused_at: None,
        on_wait: Callable[[str, int], None] = lambda site, wait_ms: None,
    ) -> None:
        self._clock = clock
        self._wall_clock = wall_clock
        self._account_sites = ACCOUNT_TIER_SITES | frozenset(account_sites)
        self._breakers: dict[str, SiteBreaker] = {}
        self._on_breaker = on_breaker
        self._refusals: dict[str, int] = {}
        self._on_refusal = on_refusal
        self._on_wait = on_wait
        self._states: dict[str, _SiteState] = {}

    def pacing_for(self, site: str) -> SitePacing:
        return (
            ACCOUNT_SITE_PACING if site in self._account_sites else DEFAULT_SITE_PACING
        )

    def restore(
        self,
        breakers: Mapping[str, SiteBreaker],
        refusals: Mapping[str, int] | None = None,
    ) -> None:
        self._breakers = dict(breakers)
        self._refusals = dict(refusals or {})

    def refused(self, site: str) -> None:
        if site in self._refusals:
            return
        refused_at = self._now()
        self._refusals[site] = refused_at
        self._on_refusal(site, refused_at)

    def refusals(self) -> tuple[tuple[str, int], ...]:
        return tuple(sorted(self._refusals.items()))

    def challenged(self, site: str) -> SiteBreaker:
        now = self._now()
        current = self._breakers.get(site)
        if current is not None and now < current.reopens_at:
            return current
        prior = (
            0
            if current is None or now - current.reopens_at >= BREAKER_RESET_SECONDS
            else current.level
        )
        level = min(prior + 1, _LEVEL_CEILING)
        breaker = SiteBreaker(level, now + cooldown_seconds(level))
        self._breakers[site] = breaker
        self._on_breaker(site, breaker)
        return breaker

    def ensure_open(self, site: str) -> None:
        self._check(site)

    def open_cooldowns(self) -> tuple[tuple[str, SiteBreaker], ...]:
        now = self._now()
        return tuple(
            (site, breaker)
            for site, breaker in sorted(self._breakers.items())
            if now < breaker.reopens_at
        )

    @asynccontextmanager
    async def navigation(self, site: str, timeout_ms: int) -> AsyncIterator[None]:
        self._check(site)
        if site in UNPACED_SITES:
            yield
            return
        now = self._clock.time()
        state = self._states.get(site)
        if state is None:
            state = self._states[site] = _SiteState(
                float(self.pacing_for(site).burst), now
            )
        arrival = _Arrival(now, held=state.occupants > 0)
        state.occupants += 1
        try:
            budget_ms = max(1, timeout_ms - PACING_GRACE_MS)
            try:
                await Deadline(self._clock, budget_ms).run(
                    self._acquire(site, state, arrival, arrival.at + budget_ms / 1000)
                )
            except DeadlineExpired:
                raise PacingTimeout(site) from None
            finally:
                self._report_wait(site, arrival)
            try:
                yield
            finally:
                state.lock.release()
        finally:
            state.occupants -= 1

    def _report_wait(self, site: str, arrival: _Arrival) -> None:
        if not arrival.held:
            return
        waited_ms = round((self._clock.time() - arrival.at) * 1000)
        if waited_ms > 0:
            self._on_wait(site, waited_ms)

    async def _acquire(
        self, site: str, state: _SiteState, arrival: _Arrival, give_up_at: float
    ) -> None:
        await state.lock.acquire()
        try:
            self._check(site)
            pacing = self.pacing_for(site)
            now = self._clock.time()
            tokens = min(
                float(pacing.burst),
                state.tokens + (now - state.updated) / pacing.min_gap_seconds,
            )
            if tokens >= 1:
                start_at, remaining = now, tokens - 1
            else:
                start_at = now + (1 - tokens) * pacing.min_gap_seconds
                remaining = 0.0
            if start_at > give_up_at:
                raise PacingTimeout(site)
            if start_at > now:
                arrival.held = True
                await self._clock.sleep_until(start_at)
                self._check(site)
            state.tokens, state.updated = remaining, start_at
        except BaseException:
            state.lock.release()
            raise

    def _check(self, site: str) -> None:
        if site in self._refusals:
            raise SiteRefusesAgents(site)
        breaker = self._breakers.get(site)
        if breaker is not None and self._now() < breaker.reopens_at:
            raise SiteCoolingDown(site, breaker.reopens_at)

    def _now(self) -> int:
        return math.ceil(self._wall_clock().timestamp())
