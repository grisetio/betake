from __future__ import annotations

from dataclasses import dataclass, replace
from typing import Final
from urllib.parse import urldefrag

from .deadlines import DeadlineClock, engine_timeout_ms
from .driver import DriverPageLoad, SemanticDriver
from .page_classifier import (
    CHALLENGE_KIND_SEVERITY,
    CONSENT_WALL_RULES,
    UNCLASSIFIED,
    ChallengeKind,
    ChallengeOutcome,
    Classification,
    PageClass,
    PageSignals,
    classify_within_budget,
)
from .protocol.errors import CHALLENGE_NEEDS_HUMAN, ProtocolError
from .registry import CHALLENGE_WAIT_SECONDS, CONSENT_WALL_WAIT_SECONDS
from .site_pacing import format_reopen_time

CHALLENGE_POLL_SECONDS: Final[float] = 0.25
CHALLENGE_DEADLINE_RESERVE_MS: Final[int] = 500
CHALLENGE_READ_BUDGET_SECONDS: Final[float] = 1.0
WAITABLE_KINDS: Final[frozenset[ChallengeKind]] = frozenset(
    {ChallengeKind.AUTOMATIC, ChallengeKind.CHECKBOX}
)
_CLEARED_CLASSES: Final[frozenset[PageClass]] = frozenset(
    {PageClass.OK, PageClass.CONSENT, PageClass.VERIFICATION, PageClass.ERROR}
)


@dataclass(frozen=True, slots=True)
class ChallengeResolution:
    url: str
    classification: Classification
    outcome: ChallengeOutcome

    @property
    def kind(self) -> ChallengeKind:
        return self.classification.challenge_kind or ChallengeKind.PUZZLE


@dataclass(frozen=True, slots=True)
class SettledPage:
    resolution: ChallengeResolution | None
    left_consent_wall: bool
    blocked: bool = False
    refused: bool = False


class ChallengeNeedsHuman(ProtocolError):
    def __init__(
        self, resolution: ChallengeResolution, site: str, reopens_at: int
    ) -> None:
        vendor = resolution.classification.vendor or "unidentified"
        super().__init__(
            CHALLENGE_NEEDS_HUMAN,
            f"{vendor} {resolution.kind.value} did not clear, needs a human; "
            f"{site} reopens at {format_reopen_time(reopens_at)}",
        )
        self.resolution = resolution
        self.site = site
        self.reopens_at = reopens_at


class ChallengeHandler:
    def __init__(
        self,
        driver: SemanticDriver,
        clock: DeadlineClock,
        *,
        wait_seconds: float = CHALLENGE_WAIT_SECONDS,
        poll_seconds: float = CHALLENGE_POLL_SECONDS,
    ) -> None:
        self._driver = driver
        self._clock = clock
        self._wait_seconds = wait_seconds
        self._poll_seconds = poll_seconds

    async def settle(
        self, tab_id: str, landing_load: DriverPageLoad | None = None
    ) -> SettledPage:
        landing = await self._classify(tab_id, landing_load)
        walled = _is_consent_wall(landing)
        if walled:
            landing = await self._leave_consent_wall(tab_id)
        resolution = await self._resolve(tab_id, landing)
        if landing.page_class is PageClass.REFUSED or (
            resolution is not None
            and resolution.classification.page_class is PageClass.REFUSED
        ):
            return SettledPage(None, walled, refused=True)
        return SettledPage(resolution, walled, landing.page_class is PageClass.BLOCKED)

    async def _resolve(
        self, tab_id: str, landing: Classification
    ) -> ChallengeResolution | None:
        if landing.page_class is not PageClass.CHALLENGE:
            return None
        url = await self._driver.get_url(tab_id)

        strongest = landing

        def resolution(outcome: ChallengeOutcome) -> ChallengeResolution:
            return ChallengeResolution(url, strongest, outcome)

        if landing.challenge_kind not in WAITABLE_KINDS:
            return resolution(ChallengeOutcome.UNRESOLVED)
        give_up_at = self._clock.time() + self._budget(self._wait_seconds)
        clicked = False
        while True:
            current = await self._classify(tab_id)
            if (
                current.page_class in _CLEARED_CLASSES
                and strongest.rule not in current.flags
            ):
                return resolution(
                    ChallengeOutcome.CLEARED_BY_CLICK
                    if clicked
                    else ChallengeOutcome.CLEARED_AUTOMATICALLY
                )
            if current.page_class is PageClass.REFUSED:
                return ChallengeResolution(url, current, ChallengeOutcome.UNRESOLVED)
            if current.page_class is PageClass.BLOCKED:
                return resolution(ChallengeOutcome.UNRESOLVED)
            if current.page_class is PageClass.CHALLENGE:
                if _severity(current) > _severity(strongest):
                    strongest = current
                if current.challenge_kind not in WAITABLE_KINDS:
                    return resolution(ChallengeOutcome.UNRESOLVED)
                if current.challenge_kind is ChallengeKind.CHECKBOX and not clicked:
                    clicked = await self._click(tab_id)
                    if clicked:
                        continue
            now = self._clock.time()
            if now >= give_up_at:
                return resolution(ChallengeOutcome.UNRESOLVED)
            await self._clock.sleep_until(min(give_up_at, now + self._poll_seconds))

    async def _leave_consent_wall(self, tab_id: str) -> Classification:
        give_up_at = self._clock.time() + self._budget(CONSENT_WALL_WAIT_SECONDS)
        while True:
            now = self._clock.time()
            if now >= give_up_at:
                return UNCLASSIFIED
            await self._clock.sleep_until(min(give_up_at, now + self._poll_seconds))
            current = await self._classify(tab_id)
            if not _is_consent_wall(current):
                return current

    def _budget(self, seconds: float) -> float:
        return min(
            seconds,
            max(0, engine_timeout_ms() - CHALLENGE_DEADLINE_RESERVE_MS) / 1000,
        )

    async def _classify(
        self, tab_id: str, landing_load: DriverPageLoad | None = None
    ) -> Classification:
        async def read() -> PageSignals:
            signals = await self._driver.read_current_page_signals(tab_id)
            if (
                landing_load is None
                or urldefrag(signals.url).url != urldefrag(landing_load.url).url
            ):
                return signals
            return replace(signals, status=landing_load.status)

        return await classify_within_budget(read, CHALLENGE_READ_BUDGET_SECONDS)

    async def _click(self, tab_id: str) -> bool:
        try:
            return await self._driver.click_challenge_checkbox(tab_id)
        except Exception:  # noqa: BLE001
            return False


def _is_consent_wall(classification: Classification) -> bool:
    return (
        classification.page_class is PageClass.CONSENT
        and classification.rule in CONSENT_WALL_RULES
    )


def _severity(classification: Classification) -> int:
    kind = classification.challenge_kind
    return -1 if kind is None else CHALLENGE_KIND_SEVERITY.index(kind)
