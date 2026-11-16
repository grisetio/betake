from __future__ import annotations

import time
from collections import deque
from collections.abc import Callable
from typing import Any, Final

from .driver import DriverDialog

MAX_PENDING_DIALOGS_PER_TAB: Final[int] = 8
MAX_EXTERNAL_APP_SCHEMES_PER_TAB: Final[int] = 8
TRACKED_RESOURCE_TYPES: Final[frozenset[str]] = frozenset(
    {"document", "fetch", "script", "stylesheet", "xhr"}
)

SETTLE_REQUEST_HOLD_SECONDS: Final[float] = 1.5


class RequestsInFlight:
    def __init__(
        self,
        clock: Callable[[], float] = time.monotonic,
        hold_s: float = SETTLE_REQUEST_HOLD_SECONDS,
    ) -> None:
        self._clock = clock
        self._hold_s = hold_s
        self._started: dict[object, dict[object, float]] = {}

    def started(self, owner: object, request: object) -> None:
        self._started.setdefault(owner, {}).setdefault(request, self._clock())

    def ended(self, owner: object, request: object) -> None:
        started = self._started.get(owner)
        if started is not None:
            started.pop(request, None)

    def holding(self, owner: object) -> int:
        return self.started_within(owner, self._hold_s)

    def started_within(self, owner: object, seconds: float) -> int:
        since = self._clock() - seconds
        return sum(1 for at in self._started.get(owner, {}).values() if at > since)

    def forget(self, owner: object) -> None:
        self._started.pop(owner, None)

    def reset(self) -> None:
        self._started.clear()


class PageActivityTracker:
    def __init__(self, requests: RequestsInFlight | None = None) -> None:
        self._dialogs: dict[str, deque[DriverDialog]] = {}
        self._unanswered_file_choosers: set[str] = set()
        self._external_apps: dict[str, list[str]] = {}
        self._prints: set[str] = set()
        self._requests = RequestsInFlight() if requests is None else requests

    def request_started(self, page: object, request: Any) -> None:
        try:
            if request.resource_type not in TRACKED_RESOURCE_TYPES:
                return
        except Exception:  # noqa: BLE001
            return
        self._requests.started(page, request)

    def request_ended(self, page: object, request: Any) -> None:
        self._requests.ended(page, request)

    def pending_requests(self, page: object) -> int:
        return self._requests.holding(page)

    def requests_in_flight(self, page: object, within_s: float) -> int:
        return self._requests.started_within(page, within_s)

    def dialog_opened(self, tab_id: str, kind: str, message: str) -> None:
        self._dialogs.setdefault(
            tab_id, deque(maxlen=MAX_PENDING_DIALOGS_PER_TAB)
        ).append(DriverDialog(kind, message))

    def take_dialogs(self, tab_id: str) -> tuple[DriverDialog, ...]:
        return tuple(self._dialogs.pop(tab_id, ()))

    def file_chooser_opened(self, tab_id: str) -> None:
        self._unanswered_file_choosers.add(tab_id)

    def take_unanswered_file_chooser(self, tab_id: str) -> bool:
        opened = tab_id in self._unanswered_file_choosers
        self._unanswered_file_choosers.discard(tab_id)
        return opened

    def external_app_requested(self, tab_id: str, scheme: str) -> None:
        schemes = self._external_apps.setdefault(tab_id, [])
        if scheme not in schemes and len(schemes) < MAX_EXTERNAL_APP_SCHEMES_PER_TAB:
            schemes.append(scheme)

    def take_external_app_requests(self, tab_id: str) -> tuple[str, ...]:
        return tuple(self._external_apps.pop(tab_id, ()))

    def print_requested(self, tab_id: str) -> None:
        self._prints.add(tab_id)

    def take_print_request(self, tab_id: str) -> bool:
        requested = tab_id in self._prints
        self._prints.discard(tab_id)
        return requested

    def forget(self, page: object, tab_id: str | None) -> None:
        self._requests.forget(page)
        if tab_id is not None:
            self._dialogs.pop(tab_id, None)
            self._unanswered_file_choosers.discard(tab_id)
            self._external_apps.pop(tab_id, None)
            self._prints.discard(tab_id)

    def reset(self) -> None:
        self._dialogs.clear()
        self._unanswered_file_choosers.clear()
        self._external_apps.clear()
        self._prints.clear()
        self._requests.reset()
