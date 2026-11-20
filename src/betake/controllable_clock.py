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


@dataclass(order=True)
class _Wait:
    deadline: float
    order: int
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
        self._monotonic = 0.0
        self._wall_base = datetime.now(UTC) if wall is None else wall
        self._wall_since = 0.0
        self._waits: list[_Wait] = []
        self._order = itertools.count()
        self._waits_changed = asyncio.Event()
        self._executor = _TrackedExecutor()

    def time(self) -> float:
        return self._monotonic

    def now(self) -> datetime:
        return self._wall_base + timedelta(seconds=self._monotonic - self._wall_since)

    async def sleep_until(self, deadline: float) -> None:
        if deadline <= self._monotonic:
            await asyncio.sleep(0)
            return
        waiter = asyncio.get_running_loop().create_future()
        heapq.heappush(self._waits, _Wait(deadline, next(self._order), waiter))
        self._waits_changed.set()
        await waiter

    def attach(self) -> None:
        asyncio.get_running_loop().set_default_executor(self._executor)

    async def answer(self, command: ClockCommand) -> ClockReading:
        await self._settle()
        match command:
            case ReadClock(until_wait_us=until):
                while until is not None and until not in self._pending_us():
                    self._waits_changed.clear()
                    await self._waits_changed.wait()
                    await self._settle()
            case AdvanceClock(us=us):
                await self._advance(self._monotonic + us / 1_000_000)
            case SetWallClock(wall_us=wall_us):
                self._wall_base = _EPOCH + wall_us * _MICROSECOND
                self._wall_since = self._monotonic
        return ClockReading(
            round(self._monotonic * 1_000_000),
            (self.now() - _EPOCH) // _MICROSECOND,
            self._pending_us(),
        )

    def _pending_us(self) -> tuple[int, ...]:
        return tuple(
            round(wait.deadline * 1_000_000)
            for wait in sorted(self._waits)
            if not wait.waiter.done()
        )

    async def _advance(self, target: float) -> None:
        while True:
            while self._waits and self._waits[0].waiter.done():
                heapq.heappop(self._waits)
            if not self._waits or self._waits[0].deadline > target:
                break
            deadline = self._waits[0].deadline
            self._monotonic = max(self._monotonic, deadline)
            while self._waits and self._waits[0].deadline == deadline:
                waiter = heapq.heappop(self._waits).waiter
                if not waiter.done():
                    waiter.set_result(None)
            await self._settle()
        self._monotonic = target

    async def _settle(self) -> None:
        ready = cast("_ReadyCallbacks", asyncio.get_running_loop())._ready
        calm = 0
        while calm < _CALM_PASSES:
            await asyncio.sleep(0)
            calm = 0 if ready or self._executor.busy else calm + 1
