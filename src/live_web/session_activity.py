from __future__ import annotations

from collections.abc import Callable
from dataclasses import dataclass


@dataclass
class _Activity:
    last: float
    requests: int = 0


class SessionActivity:
    def __init__(self, now: Callable[[], float]) -> None:
        self._now = now
        self._entries: dict[str, _Activity] = {}

    def touch(self, session_id: str) -> bool:
        entry = self._entries.get(session_id)
        if entry is None:
            self._entries[session_id] = _Activity(self._now())
            return True
        entry.last = self._now()
        return False

    def begin(self, session_id: str) -> None:
        self.touch(session_id)
        self._entries[session_id].requests += 1

    def end(self, session_id: str) -> None:
        entry = self._entries.get(session_id)
        if entry is None:
            return
        entry.requests = max(0, entry.requests - 1)
        entry.last = self._now()

    def busy(self, session_id: str) -> bool:
        entry = self._entries.get(session_id)
        return entry is not None and entry.requests > 0

    def last(self, session_id: str) -> float | None:
        entry = self._entries.get(session_id)
        return None if entry is None else entry.last

    def sessions(self) -> tuple[str, ...]:
        return tuple(self._entries)

    def drop(self, session_id: str) -> None:
        self._entries.pop(session_id, None)
