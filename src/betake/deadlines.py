from __future__ import annotations

import asyncio
import math
from collections.abc import Awaitable, Iterator
from contextlib import contextmanager
from contextvars import ContextVar
from typing import Final, Protocol, TypeVar

_Result = TypeVar("_Result")

UNBOUND_ENGINE_TIMEOUT_MS: Final[int] = 30_000


class DeadlineClock(Protocol):
    def time(self) -> float: ...

    async def sleep_until(self, deadline: float) -> None: ...


class EventLoopClock:
    def time(self) -> float:
        return asyncio.get_running_loop().time()

    async def sleep_until(self, deadline: float) -> None:
        await asyncio.sleep(max(0.0, deadline - self.time()))


class DeadlineExpired(Exception):
    pass


async def run_within[Result](
    clock: DeadlineClock, awaitable: Awaitable[Result], seconds: float
) -> Result:
    work = asyncio.ensure_future(awaitable)
    timer: asyncio.Future[None] | None = None
    try:
        await asyncio.sleep(0)
        if work.done():
            return work.result()
        timer = asyncio.ensure_future(clock.sleep_until(clock.time() + seconds))
        await asyncio.wait((work, timer), return_when=asyncio.FIRST_COMPLETED)
        if not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)
            if work.cancelled():
                raise TimeoutError
        return work.result()
    finally:
        if timer is not None and not timer.done():
            timer.cancel()
            await asyncio.gather(timer, return_exceptions=True)
        if not work.done():
            work.cancel()
            await asyncio.gather(work, return_exceptions=True)


class Deadline:
    def __init__(self, clock: DeadlineClock, timeout_ms: int) -> None:
        self._clock = clock
        self._expires_at = clock.time() + timeout_ms / 1000
        self._paused_at: float | None = None
        self._changed = asyncio.Event()

    def check(self) -> None:
        if self._paused_at is None and self._clock.time() > self._expires_at:
            raise DeadlineExpired

    def remaining_ms(self) -> int:
        reference = self._clock.time() if self._paused_at is None else self._paused_at
        return max(1, math.ceil((self._expires_at - reference) * 1000))

    @property
    def paused(self) -> bool:
        return self._paused_at is not None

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


_ENGINE_DEADLINE: ContextVar[Deadline | None] = ContextVar(
    "betake_engine_deadline", default=None
)


@contextmanager
def engine_deadline(deadline: Deadline | None) -> Iterator[None]:
    token = _ENGINE_DEADLINE.set(deadline)
    try:
        yield
    finally:
        _ENGINE_DEADLINE.reset(token)


@contextmanager
def engine_deadline_paused() -> Iterator[None]:
    deadline = _ENGINE_DEADLINE.get()
    if deadline is None or deadline.paused:
        yield
        return
    deadline.pause()
    try:
        yield
    finally:
        deadline.resume()


def current_engine_deadline() -> Deadline | None:
    return _ENGINE_DEADLINE.get()


def engine_timeout_ms(ceiling_ms: int | None = None) -> int:
    deadline = _ENGINE_DEADLINE.get()
    remaining = (
        UNBOUND_ENGINE_TIMEOUT_MS if deadline is None else deadline.remaining_ms()
    )
    return remaining if ceiling_ms is None else min(remaining, ceiling_ms)
