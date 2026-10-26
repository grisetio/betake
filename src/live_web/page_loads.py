from __future__ import annotations

import asyncio
import functools
from collections import deque
from collections.abc import Awaitable, Callable, Sequence
from typing import Any, Final
from urllib.parse import urldefrag

from .challenges import ChallengeResolution
from .driver import DriverPageLoad, SemanticDriver
from .journal import (
    UNKNOWN_LAUNCH_CONFIG,
    EventContext,
    JournalEvent,
    JournalValidationError,
    PageLoadEvent,
)
from .page_classifier import (
    BODY_PREFIX_LIMIT,
    CLASSIFICATION_BUDGET_SECONDS,
    AbckState,
    ChallengeOutcome,
    Classification,
    PageSignals,
    abck_state,
    classify_within_budget,
    protection_cookie_names,
    registrable_site,
)

MAX_PENDING_LOADS_PER_TAB: Final[int] = 16
_BODY_PROBE: Final[str] = (
    "limit => { const text = document.body ? document.body.innerText : '';"
    " return [text.slice(0, limit), text.length]; }"
)


def _document_key(url: str) -> str:
    return urldefrag(url).url


class PageLoadTracker:
    def __init__(self) -> None:
        self._staged: dict[object, tuple[str, int]] = {}
        self._pending: dict[str, deque[DriverPageLoad]] = {}

    def response(self, page: object, response: Any) -> None:
        try:
            request = response.request
            if not request.is_navigation_request() or request.frame.parent_frame:
                return
            self._staged[page] = (str(response.url), int(response.status))
        except Exception:  # noqa: BLE001
            return

    def navigated(self, page: object, tab_id: str, url: str) -> None:
        staged = self._staged.pop(page, None)
        if staged is None or _document_key(staged[0]) != _document_key(url):
            return
        pending = self._pending.setdefault(
            tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
        )
        pending.append(DriverPageLoad(url, staged[1]))

    def forget(self, page: object, tab_id: str | None) -> None:
        self._staged.pop(page, None)
        if tab_id is not None:
            self._pending.pop(tab_id, None)

    def reset(self) -> None:
        self._staged.clear()
        self._pending.clear()

    def tab_ids(self) -> tuple[str, ...]:
        return tuple(tab_id for tab_id, loads in self._pending.items() if loads)

    def take(self, tab_id: str) -> tuple[DriverPageLoad, ...]:
        return tuple(self._pending.pop(tab_id, ()))


async def read_current_signals(
    page: Any,
    cookies_for: Callable[[str], Any],
    status: int | None,
) -> PageSignals:
    current = page.url
    title, body, cookies = await asyncio.gather(
        page.title(),
        page.evaluate(_BODY_PROBE, BODY_PREFIX_LIMIT),
        cookies_for(current),
    )
    prefix, length = body
    frames: Sequence[Any] = page.frames
    names = tuple(str(cookie["name"]) for cookie in cookies)
    abck = next(
        (str(cookie["value"]) for cookie in cookies if cookie["name"] == "_abck"),
        None,
    )
    return PageSignals(
        url=current,
        title=title,
        status=status,
        frame_urls=tuple(str(frame.url) for frame in frames),
        cookie_names=protection_cookie_names(names),
        abck_state=abck_state(abck),
        body_prefix=str(prefix),
        body_length=int(length),
    )


async def read_page_signals(
    page: Any,
    cookies_for: Callable[[str], Any],
    load: DriverPageLoad,
) -> PageSignals:
    if _document_key(page.url) != _document_key(load.url):
        return PageSignals(load.url, "", load.status, (), (), AbckState.ABSENT, "", 0)
    return await read_current_signals(page, cookies_for, load.status)


class PageLoadRecorder:
    def __init__(
        self,
        driver: SemanticDriver,
        owner_of: Callable[[str], Awaitable[str | None]],
        record: Callable[[JournalEvent], None],
    ) -> None:
        self._driver = driver
        self._owner_of = owner_of
        self._record = record
        self.launch_config = UNKNOWN_LAUNCH_CONFIG
        self._resolutions: dict[str, deque[ChallengeResolution]] = {}

    def resolved(self, tab_id: str, resolution: ChallengeResolution) -> None:
        self._resolutions.setdefault(
            tab_id, deque(maxlen=MAX_PENDING_LOADS_PER_TAB)
        ).append(resolution)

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
            await asyncio.wait_for(
                self._record_pending(context, workspace_id),
                CLASSIFICATION_BUDGET_SECONDS * 2,
            )
        except Exception:  # noqa: BLE001
            return

    async def _record_pending(
        self, context: EventContext, workspace_id: str | None
    ) -> None:
        loop = asyncio.get_running_loop()
        deadline = loop.time() + CLASSIFICATION_BUDGET_SECONDS
        pending: list[tuple[str, DriverPageLoad]] = []
        for tab_id in self._driver.page_load_tab_ids():
            if await self._owner_of(tab_id) == workspace_id:
                pending.extend(
                    (tab_id, load) for load in self._driver.take_page_loads(tab_id)
                )
        for tab_id, load in pending:
            site = registrable_site(load.url)
            if site is None:
                continue
            resolution = self._claim(tab_id, load.url)
            if resolution is None:
                classification = await classify_within_budget(
                    functools.partial(self._driver.read_page_signals, tab_id, load),
                    max(0.0, deadline - loop.time()),
                )
            else:
                classification = resolution.classification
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
