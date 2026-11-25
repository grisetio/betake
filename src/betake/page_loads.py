from __future__ import annotations

import functools
from collections import deque
from collections.abc import Awaitable, Callable
from dataclasses import dataclass
from typing import Final
from urllib.parse import urldefrag

from .challenges import ChallengeResolution
from .deadlines import DeadlineClock, EventLoopClock, run_within
from .driver import DriverPageLoad, SemanticDriver
from .journal import (
    UNKNOWN_LAUNCH_CONFIG,
    EventContext,
    JournalEvent,
    JournalValidationError,
    PageLoadEvent,
)
from .page_classifier import (
    CLASSIFICATION_BUDGET_SECONDS,
    CLEARED_OUTCOMES,
    AbckState,
    ChallengeOutcome,
    Classification,
    PageSignals,
    classify,
    classify_within_budget,
    registrable_site,
)

MAX_PENDING_LOADS_PER_TAB: Final[int] = 16
_CONTROL_SELECTOR: Final[str] = (
    "button, input:not([type=hidden]), select, textarea, [role=button]"
)
_BODY_PROBE: Final[str] = (
    "limit => { const text = document.body ? document.body.innerText : '';"
    " return [text.slice(0, limit), text.length, document.links.length,"
    f" document.querySelectorAll('{_CONTROL_SELECTOR}').length,"
    " document.contentType]; }"
)


def _document_key(url: str) -> str:
    return urldefrag(url).url


def status_only_signals(load: DriverPageLoad) -> PageSignals:
    return PageSignals(load.url, "", load.status, (), (), AbckState.ABSENT, "", 0)


@dataclass(slots=True)
class _HeldLoad:
    load: DriverPageLoad
    resolution: ChallengeResolution | None = None


class PageLoadRecorder:
    def __init__(
        self,
        driver: SemanticDriver,
        owner_of: Callable[[str], Awaitable[str | None]],
        record: Callable[[JournalEvent], None],
        *,
        clock: DeadlineClock | None = None,
    ) -> None:
        self._driver = driver
        self._owner_of = owner_of
        self._record = record
        self._clock = EventLoopClock() if clock is None else clock
        self.launch_config = UNKNOWN_LAUNCH_CONFIG
        self._resolutions: dict[str, deque[ChallengeResolution]] = {}
        self._held: dict[str, deque[_HeldLoad]] = {}
        self._landings: dict[str, _HeldLoad] = {}
        self._sites: dict[str, str] = {}

    def recorded_site(self, tab_id: str) -> str | None:
        return self._sites.get(tab_id)

    def forget_site(self, tab_id: str) -> None:
        self._sites.pop(tab_id, None)

    def forget_sites(self) -> None:
        self._sites.clear()

    def landed(self, tab_id: str) -> DriverPageLoad | None:
        self._landings.pop(tab_id, None)
        held = self._hold(tab_id, self._driver.take_page_loads(tab_id))
        if not held:
            return None
        self._landings[tab_id] = held[-1]
        return held[-1].load

    def resolved(self, tab_id: str, resolution: ChallengeResolution) -> None:
        landing = self._landings.pop(tab_id, None)
        if landing is None:
            self._resolutions.setdefault(
                tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
            ).append(resolution)
            return
        landing.resolution = resolution
        if resolution.outcome in CLEARED_OUTCOMES:
            self._hold(tab_id, self._driver.take_page_loads(tab_id)[-1:])

    def _hold(
        self, tab_id: str, loads: tuple[DriverPageLoad, ...]
    ) -> tuple[_HeldLoad, ...]:
        held = tuple(_HeldLoad(load) for load in loads)
        if held:
            self._held.setdefault(
                tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
            ).extend(held)
        return held

    def _claim(self, tab_id: str, url: str) -> ChallengeResolution | None:
        queue = self._resolutions.get(tab_id)
        if queue is None:
            return None
        for resolution in queue:
            if _document_key(resolution.url) == _document_key(url):
                queue.remove(resolution)
                return resolution
        return None

    def _unclaimed(self, tab_id: str) -> tuple[ChallengeResolution, ...]:
        return tuple(self._resolutions.pop(tab_id, ()))

    async def record_pending(
        self, context: EventContext, workspace_id: str | None
    ) -> None:
        try:
            await run_within(
                self._clock,
                self._record_pending(context, workspace_id),
                CLASSIFICATION_BUDGET_SECONDS * 2,
            )
        except Exception:  # noqa: BLE001
            return

    async def _record_pending(
        self, context: EventContext, workspace_id: str | None
    ) -> None:
        deadline = self._clock.time() + CLASSIFICATION_BUDGET_SECONDS
        pending: list[tuple[str, _HeldLoad, bool]] = []
        tab_ids = dict.fromkeys((*self._held, *self._driver.page_load_tab_ids()))
        for tab_id in tab_ids:
            if await self._owner_of(tab_id) != workspace_id:
                continue
            self._landings.pop(tab_id, None)
            held = (
                *self._held.pop(tab_id, ()),
                *map(_HeldLoad, self._driver.take_page_loads(tab_id)),
            )
            pending.extend(
                (tab_id, entry, index == len(held) - 1)
                for index, entry in enumerate(held)
            )
        for tab_id, entry, current in pending:
            load = entry.load
            site = registrable_site(load.url)
            if site is None:
                continue
            resolution = entry.resolution or self._claim(tab_id, load.url)
            if resolution is not None:
                classification = resolution.classification
            elif current:
                classification = await classify_within_budget(
                    functools.partial(self._driver.read_page_signals, tab_id, load),
                    max(0.0, deadline - self._clock.time()),
                    self._clock,
                )
            else:
                classification = classify(status_only_signals(load))
            if current:
                self._sites[tab_id] = site
            self._append(
                context,
                site,
                classification,
                load.status,
                None if resolution is None else resolution.outcome,
            )
        for tab_id in self._resolution_tab_ids():
            if await self._owner_of(tab_id) != workspace_id:
                continue
            for resolution in self._unclaimed(tab_id):
                site = registrable_site(resolution.url)
                if site is not None:
                    self._append(
                        context,
                        site,
                        resolution.classification,
                        None,
                        resolution.outcome,
                    )

    def _resolution_tab_ids(self) -> tuple[str, ...]:
        return tuple(tab_id for tab_id, queue in self._resolutions.items() if queue)

    def _append(
        self,
        context: EventContext,
        site: str,
        classification: Classification,
        status: int | None,
        outcome: ChallengeOutcome | None,
    ) -> None:
        try:
            self._record(
                PageLoadEvent(
                    context,
                    site,
                    classification.page_class,
                    classification.vendor,
                    classification.rule,
                    status,
                    classification.flags,
                    self.launch_config,
                    outcome,
                )
            )
        except JournalValidationError:
            return
