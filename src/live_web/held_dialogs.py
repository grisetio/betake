from __future__ import annotations

import asyncio
from collections import Counter
from collections.abc import Awaitable, Iterator
from contextlib import contextmanager
from dataclasses import dataclass
from typing import Any, Final, TypeVar

from .driver import DriverDialog

ANSWERED_AT_ONCE: Final[frozenset[str]] = frozenset({"alert"})

_Result = TypeVar("_Result")


@dataclass(frozen=True)
class HeldDialog:
    handle: object
    dialog: DriverDialog


class HeldDialogs:
    def __init__(self) -> None:
        self._holds: Counter[str] = Counter()
        self._open: dict[str, HeldDialog] = {}
        self._waiters: dict[str, set[asyncio.Future[None]]] = {}
        self._interrupted: set[asyncio.Task[Any]] = set()

    @contextmanager
    def holding(self, tab_id: str) -> Iterator[None]:
        self._holds[tab_id] += 1
        try:
            yield
        finally:
            self._holds[tab_id] -= 1
            if self._holds[tab_id] <= 0:
                del self._holds[tab_id]

    def hold(self, tab_id: str, handle: object, dialog: DriverDialog) -> bool:
        if (
            not self._holds[tab_id]
            or tab_id in self._open
            or dialog.kind in ANSWERED_AT_ONCE
        ):
            return False
        self._open[tab_id] = HeldDialog(handle, dialog)
        for waiter in self._waiters.pop(tab_id, ()):
            if not waiter.done():
                waiter.set_result(None)
        return True

    def open(self, tab_id: str) -> DriverDialog | None:
        held = self._open.get(tab_id)
        return None if held is None else held.dialog

    def release(self, tab_id: str) -> HeldDialog | None:
        return self._open.pop(tab_id, None)

    def closed(self, tab_id: str, handle: object) -> None:
        held = self._open.get(tab_id)
        if held is not None and held.handle == handle:
            del self._open[tab_id]

    async def until_dialog(
        self, tab_id: str, work: Awaitable[_Result]
    ) -> _Result | None:
        task: asyncio.Task[_Result] = asyncio.ensure_future(work)
        if not self._holds[tab_id]:
            return await task
        if tab_id in self._open:
            self._interrupt(task)
            return None
        waiter = asyncio.get_running_loop().create_future()
        waiters = self._waiters.setdefault(tab_id, set())
        waiters.add(waiter)
        try:
            await asyncio.wait({task, waiter}, return_when=asyncio.FIRST_COMPLETED)
        except asyncio.CancelledError:
            task.cancel()
            raise
        finally:
            waiters.discard(waiter)
            if not waiters:
                self._waiters.pop(tab_id, None)
            waiter.cancel()
        if task.done():
            return task.result()
        self._interrupt(task)
        return None

    def _interrupt(self, task: asyncio.Task[Any]) -> None:
        self._interrupted.add(task)
        task.add_done_callback(self._finished)

    def _finished(self, task: asyncio.Task[Any]) -> None:
        self._interrupted.discard(task)
        if not task.cancelled():
            task.exception()

    def forget(self, tab_id: str) -> None:
        self._open.pop(tab_id, None)

    def reset(self) -> None:
        self._open.clear()
        for task in tuple(self._interrupted):
            task.cancel()
