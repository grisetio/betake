from __future__ import annotations

import asyncio
from collections.abc import Callable, Iterator, Mapping
from contextlib import contextmanager
from dataclasses import dataclass
from typing import TYPE_CHECKING, Final

from .page_downloads import MAX_PENDING_DOWNLOADS_PER_TAB

if TYPE_CHECKING:
    from .downloads import DownloadedFile
    from .driver import SemanticDriver

LATE_DOWNLOADS_KEY: Final = "late_downloads"


@dataclass(frozen=True)
class Unclaimed:
    tab_id: str
    workspace_id: str | None
    after: str | None


@dataclass
class _Window:
    depth: int = 0
    unclaimed: bool = False


class DownloadClaims:
    def __init__(
        self,
        driver: SemanticDriver,
        owner_of: Callable[[str], str | None],
        on_unclaimed: Callable[[Unclaimed], None],
    ) -> None:
        self._driver = driver
        self._owner_of = owner_of
        self._on_unclaimed = on_unclaimed
        self._windows: dict[str, _Window] = {}
        self._actions: dict[tuple[str, str], str] = {}
        self._arrivals: dict[str, list[Mapping[str, object]]] = {}
        self._waiters: dict[str, set[asyncio.Event]] = {}

    def acted(self, workspace_id: str, tab_id: str, command: str) -> None:
        self._actions[(workspace_id, tab_id)] = command

    def started(self, tab_id: str) -> None:
        window = self._windows.get(tab_id)
        if window is not None:
            window.unclaimed = True
            return
        self._release(tab_id)

    @contextmanager
    def collecting(self, tab_id: str) -> Iterator[None]:
        window = self._windows.setdefault(tab_id, _Window())
        window.depth += 1
        try:
            yield
        finally:
            window.depth -= 1
            if window.depth == 0:
                del self._windows[tab_id]
                if window.unclaimed:
                    self._release(tab_id)

    async def take(self, tab_id: str, *, timeout_ms: int) -> tuple[DownloadedFile, ...]:
        window = self._windows.get(tab_id)
        if window is not None:
            window.unclaimed = False
        return await self._driver.take_downloads(tab_id, timeout_ms=timeout_ms)

    def has_room(self, workspace_id: str, tab_id: str) -> bool:
        held = self._arrivals.get(workspace_id, ())
        return (
            sum(1 for kept in held if kept["tab_id"] == tab_id)
            < MAX_PENDING_DOWNLOADS_PER_TAB
        )

    def arrived(self, workspace_id: str, entry: Mapping[str, object]) -> None:
        self._arrivals.setdefault(workspace_id, []).append(entry)
        self._wake(workspace_id)

    def deliver(self, workspace_id: str) -> tuple[Mapping[str, object], ...]:
        return tuple(self._arrivals.pop(workspace_id, ()))

    async def next_arrivals(
        self, workspace_id: str
    ) -> tuple[Mapping[str, object], ...]:
        while not (held := self.deliver(workspace_id)):
            woken = asyncio.Event()
            waiters = self._waiters.setdefault(workspace_id, set())
            waiters.add(woken)
            try:
                await woken.wait()
            finally:
                waiters.discard(woken)
                if not waiters:
                    self._waiters.pop(workspace_id, None)
        return held

    def undeliver(
        self, workspace_id: str, entries: tuple[Mapping[str, object], ...]
    ) -> None:
        if entries:
            self._arrivals.setdefault(workspace_id, [])[:0] = entries
            self._wake(workspace_id)

    def _wake(self, workspace_id: str) -> None:
        for woken in self._waiters.get(workspace_id, ()):
            woken.set()

    def forget_workspace(self, workspace_id: str) -> None:
        self._arrivals.pop(workspace_id, None)
        for key in [key for key in self._actions if key[0] == workspace_id]:
            del self._actions[key]

    def forget_actions(self) -> None:
        self._actions.clear()

    def _release(self, tab_id: str) -> None:
        workspace_id = self._owner_of(tab_id)
        after = (
            None if workspace_id is None else self._actions.get((workspace_id, tab_id))
        )
        self._on_unclaimed(Unclaimed(tab_id, workspace_id, after))
