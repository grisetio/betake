from __future__ import annotations

import asyncio
import heapq
import itertools
import threading
from collections import deque
from collections.abc import Callable
from concurrent.futures import Future, ThreadPoolExecutor
from dataclasses import dataclass, field
from datetime import UTC, datetime, timedelta
from typing import Final, Protocol, cast

from .protocol.clock import (
    AdvanceClock,
    ClockCommand,
    ClockReading,
    ReadClock,
    SetWallClock,
)

_EPOCH: Final = datetime(1970, 1, 1, tzinfo=UTC)
_MICROSECOND: Final = timedelta(microseconds=1)
_CALM_PASSES: Final = 2


class _ReadyCallbacks(Protocol):
    _ready: deque[object]


class SyncedAdapter(Protocol):
    @property
    def synced(self) -> bool: ...

    async def sync(self) -> None: ...


@dataclass(order=True)
class _Wait:
    deadline_us: int
    order: int
    deadline: float = field(compare=False)
    waiter: asyncio.Future[None] = field(compare=False)


class _TrackedExecutor(ThreadPoolExecutor):
    def __init__(self) -> None:
        super().__init__(thread_name_prefix="betake-clock")
        self._running_lock = threading.Lock()
        self._running = 0

    @property
    def busy(self) -> bool:
        with self._running_lock:
            return self._running > 0

    def _finished(self) -> None:
        with self._running_lock:
            self._running -= 1

    def submit[**Params, Result](
        self,
        fn: Callable[Params, Result],
        /,
        *args: Params.args,
        **kwargs: Params.kwargs,
    ) -> Future[Result]:
        outcome: Future[Result] = Future()

        def run() -> None:
            try:
                if outcome.set_running_or_notify_cancel():
                    try:
                        result = fn(*args, **kwargs)
                    except BaseException as error:  # noqa: BLE001
                        outcome.set_exception(error)
                    else:
                        outcome.set_result(result)
            finally:
                self._finished()

        with self._running_lock:
            self._running += 1
        try:
            super().submit(run)
        except BaseException:
            self._finished()
            raise
        return outcome


class ControllableClock:
    def __init__(self, wall: datetime | None = None) -> None:
        self._monotonic_us = 0
        self._reached = 0.0
        self._wall_base = datetime.now(UTC) if wall is None else wall
        self._wall_since_us = 0
        self._waits: list[_Wait] = []
        self._order = itertools.count()
        self._waits_changed = asyncio.Event()
        self._serving = asyncio.Lock()
        self._executor = _TrackedExecutor()
        self._adapters: list[SyncedAdapter] = []

    def time(self) -> float:
        return max(self._monotonic_us / 1_000_000, self._reached)

    def now(self) -> datetime:
        return (
            self._wall_base + (self._monotonic_us - self._wall_since_us) * _MICROSECOND
        )

    async def sleep_until(self, deadline: float) -> None:
        if deadline <= self.time():
            await asyncio.sleep(0)
            return
        deadline_us = max(round(deadline * 1_000_000), self._monotonic_us)
        waiter = asyncio.get_running_loop().create_future()
        heapq.heappush(
            self._waits, _Wait(deadline_us, next(self._order), deadline, waiter)
        )
        self._waits_changed.set()
        await waiter

    def watch_adapter(self, adapter: SyncedAdapter) -> None:
        self._adapters.append(adapter)

    def attach(self) -> None:
        asyncio.get_running_loop().set_default_executor(self._executor)

    async def answer(self, command: ClockCommand) -> ClockReading:
        await self._serving.acquire()
        serving = True
        try:
            await self._settle()
            match command:
                case ReadClock(until_wait_us=until):
                    while until is not None and until not in self._pending_us():
                        self._waits_changed.clear()
                        self._serving.release()
                        serving = False
                        await self._waits_changed.wait()
                        await self._serving.acquire()
                        serving = True
                        await self._settle()
                case AdvanceClock(us=us):
                    await self._advance(self._monotonic_us + us)
                case SetWallClock(wall_us=wall_us):
                    self._wall_base = _EPOCH + wall_us * _MICROSECOND
                    self._wall_since_us = self._monotonic_us
            return ClockReading(
                self._monotonic_us,
                (self.now() - _EPOCH) // _MICROSECOND,
                self._pending_us(),
            )
        finally:
            if serving:
                self._serving.release()

    def _pending_us(self) -> tuple[int, ...]:
        return tuple(
            wait.deadline_us for wait in sorted(self._waits) if not wait.waiter.done()
        )

    async def _advance(self, target_us: int) -> None:
        while True:
            while self._waits and self._waits[0].waiter.done():
                heapq.heappop(self._waits)
            if not self._waits or self._waits[0].deadline_us > target_us:
                break
            deadline_us = self._waits[0].deadline_us
            self._monotonic_us = max(self._monotonic_us, deadline_us)
            while self._waits and self._waits[0].deadline_us == deadline_us:
                wait = heapq.heappop(self._waits)
                if not wait.waiter.done():
                    self._reached = max(self._reached, wait.deadline)
                    wait.waiter.set_result(None)
            await self._settle()
        self._monotonic_us = target_us

    async def _settle(self) -> None:
        ready = cast("_ReadyCallbacks", asyncio.get_running_loop())._ready
        calm = 0
        while calm < _CALM_PASSES:
            await asyncio.sleep(0)
            if ready or self._executor.busy:
                calm = 0
                continue
            unsynced = [adapter for adapter in self._adapters if not adapter.synced]
            if unsynced:
                await asyncio.gather(*(adapter.sync() for adapter in unsynced))
                calm = 0
                continue
            calm += 1
