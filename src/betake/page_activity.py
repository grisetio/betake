from __future__ import annotations

from collections import deque
from typing import Any, Final

from .driver import DriverDialog

MAX_PENDING_DIALOGS_PER_TAB: Final[int] = 8
MAX_EXTERNAL_APP_SCHEMES_PER_TAB: Final[int] = 8
TRACKED_RESOURCE_TYPES: Final[frozenset[str]] = frozenset(
    {"document", "fetch", "script", "stylesheet", "xhr"}
)


class PageActivityTracker:
    def __init__(self) -> None:
        self._dialogs: dict[str, deque[DriverDialog]] = {}
        self._unanswered_file_choosers: set[str] = set()
        self._external_apps: dict[str, list[str]] = {}
        self._prints: set[str] = set()
        self._requests: dict[object, set[object]] = {}

    def request_started(self, page: object, request: Any) -> None:
        try:
            if request.resource_type not in TRACKED_RESOURCE_TYPES:
                return
        except Exception:  # noqa: BLE001
            return
        self._requests.setdefault(page, set()).add(request)

    def request_ended(self, page: object, request: Any) -> None:
        pending = self._requests.get(page)
        if pending is not None:
            pending.discard(request)

    def pending_requests(self, page: object) -> int:
        return len(self._requests.get(page, ()))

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
        self._requests.pop(page, None)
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
        self._requests.clear()
