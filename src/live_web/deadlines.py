"""Pausable elapsed-time deadlines for queued and executing requests."""

from __future__ import annotations

import asyncio
from collections.abc import Awaitable
from typing import Protocol, TypeVar

_Result = TypeVar("_Result")


class DeadlineClock(Protocol):
    """Monotonic time and an interruptible wait until a point on that clock."""

    def time(self) -> float: ...

    async def sleep_until(self, deadline: float) -> None: ...


class EventLoopClock:
    """Deadline clock backed by the active asyncio event loop."""

    def time(self) -> float:
        return asyncio.get_running_loop().time()

    async def sleep_until(self, deadline: float) -> None:
        await asyncio.sleep(max(0.0, deadline - self.time()))


class DeadlineExpired(Exception):
    """The awaited work did not finish by its elapsed-time deadline."""


class Deadline:
    """Run awaitables against one pause-aware elapsed-time budget."""

    def __init__(self, clock: DeadlineClock, timeout_ms: int) -> None:
        self._clock = clock
        self._expires_at = clock.time() + timeout_ms / 1000
        self._paused_at: float | None = None
        self._changed = asyncio.Event()

    def check(self) -> None:
        if self._paused_at is None and self._clock.time() > self._expires_at:
            raise DeadlineExpired

    def pause(self) -> None:
        if self._paused_at is None:
            self._paused_at = self._clock.time()
            self._changed.set()

    def resume(self) -> None:
        if self._paused_at is None:
            return
        self._expires_at += self._clock.time() - self._paused_at
        self._paused_at = None
        self._changed.set()

    async def run(self, awaitable: Awaitable[_Result]) -> _Result:
        work = asyncio.ensure_future(awaitable)
        changed: asyncio.Task[bool] | None = None
        timer: asyncio.Task[None] | None = None
        try:
            while True:
                if work.done():
                    return await work
                self.check()

                changed = asyncio.create_task(self._changed.wait())
                timer = (
                    asyncio.create_task(self._clock.sleep_until(self._expires_at))
                    if self._paused_at is None
                    else None
                )
                waits = {work, changed}
                if timer is not None:
                    waits.add(timer)
                await asyncio.wait(waits, return_when=asyncio.FIRST_COMPLETED)

                if work.done():
                    return await work
                if changed.done():
                    self._changed.clear()
                    if timer is not None and not timer.done():
                        timer.cancel()
                        await asyncio.gather(timer, return_exceptions=True)
                    continue
                if timer is not None and timer.done():
                    raise DeadlineExpired
        finally:
            pending = tuple(
                task
                for task in (work, changed, timer)
                if task is not None and not task.done()
            )
            for task in pending:
                task.cancel()
            for task in pending:
                await asyncio.gather(task, return_exceptions=True)
