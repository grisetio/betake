from __future__ import annotations

import asyncio
import contextlib
import math
import time
from collections.abc import Awaitable, Callable
from typing import Any

from .driver import DriverJsonResponse
from .page_data import (
    DATA_BODY_MAX_BYTES,
    DATA_FRESH_DOCUMENT_SECONDS,
    DATA_LOADING_POLL_SECONDS,
    DATA_MAX_READING,
    DATA_REQUEST_TYPES,
    DATA_TAB_MAX_BYTES,
    DATA_TAB_MAX_ENTRIES,
    is_json_type,
    redacted_json,
    safe_url,
)


class ResponseBodies:
    def __init__(
        self,
        *,
        max_body_bytes: int = DATA_BODY_MAX_BYTES,
        max_bytes: int = DATA_TAB_MAX_BYTES,
        max_entries: int = DATA_TAB_MAX_ENTRIES,
        max_reading: int = DATA_MAX_READING,
        fresh_document_s: float = DATA_FRESH_DOCUMENT_SECONDS,
    ) -> None:
        self._max_body_bytes = max_body_bytes
        self._max_bytes = max_bytes
        self._max_entries = max_entries
        self._max_reading = max_reading
        self._fresh_document_s = fresh_document_s
        self._next_sequence = 1
        self._kept: dict[object, dict[int, DriverJsonResponse]] = {}
        self._kept_bytes: dict[object, int] = {}
        self._floors: dict[object, int] = {}
        self._navigations: dict[object, int] = {}
        self._reading: dict[object, set[asyncio.Task[None]]] = {}
        self._requested: dict[object, dict[object, int]] = {}
        self._committed: dict[object, float] = {}

    def requested(self, page: object, request: Any) -> None:
        try:
            if request.resource_type not in DATA_REQUEST_TYPES:
                return
        except Exception:  # noqa: BLE001
            return
        self.started(page, request)

    def started(self, page: object, request: object) -> None:
        self._requested.setdefault(page, {})[request] = self._allocate()

    def request_ended(self, page: object, request: object) -> None:
        self._requested.get(page, {}).pop(request, None)

    def loading(self, page: object) -> int:
        return len(self._requested.get(page, {})) + len(self._reading.get(page, ()))

    def response(self, page: object, response: Any) -> None:
        sequence = self._allocate()
        try:
            request = response.request
            self.request_ended(page, request)
            if request.is_navigation_request() and request.frame.parent_frame is None:
                self._navigations[page] = sequence
            headers = response.headers
            declared = headers.get("content-type")
            length = headers.get("content-length")
            url = str(response.url)
            body = response.body
        except Exception:  # noqa: BLE001
            return
        self._expect_body(page, sequence, url, declared, length, body)

    def responded(
        self,
        page: object,
        request: object,
        *,
        url: str,
        declared: str | None,
        length: int | None,
        body: Callable[[], Awaitable[bytes]],
        navigation: bool = False,
    ) -> None:
        sequence = self._allocate()
        self.request_ended(page, request)
        if navigation:
            self._navigations[page] = sequence
        self._expect_body(page, sequence, url, declared, length, body)

    def _allocate(self) -> int:
        sequence = self._next_sequence
        self._next_sequence += 1
        return sequence

    def _expect_body(
        self,
        page: object,
        sequence: int,
        url: str,
        declared: object,
        length: object,
        body: Callable[[], Awaitable[object]],
    ) -> None:
        if not is_json_type(declared) or _too_long(length, self._max_body_bytes):
            return
        reading = self._reading.setdefault(page, set())
        if len(reading) >= self._max_reading:
            return
        task = asyncio.ensure_future(self._read(page, sequence, url, body))
        reading.add(task)
        task.add_done_callback(reading.discard)

    def navigated(self, page: object) -> None:
        sequence = self._navigations.pop(page, None)
        if sequence is None:
            return
        self._floors[page] = sequence
        self._committed[page] = time.monotonic()
        kept = self._kept.get(page, {})
        for stale in [number for number in kept if number < sequence]:
            self._drop(page, stale)
        requested = self._requested.get(page, {})
        older = [
            request for request, started in requested.items() if started < sequence
        ]
        for request in older:
            del requested[request]

    async def captured(
        self, page: object, timeout_s: float
    ) -> tuple[DriverJsonResponse, ...]:
        fresh_until = self._committed.get(page, -math.inf) + self._fresh_document_s
        deadline = time.monotonic() + timeout_s
        while (remaining := deadline - time.monotonic()) > 0:
            if not self.loading(page) and time.monotonic() >= fresh_until:
                break
            pause = min(remaining, DATA_LOADING_POLL_SECONDS)
            reading = tuple(self._reading.get(page, ()))
            if reading:
                await asyncio.wait(
                    reading, timeout=pause, return_when=asyncio.FIRST_COMPLETED
                )
            else:
                await asyncio.sleep(pause)
        kept = self._kept.get(page, {})
        return tuple(kept[number] for number in sorted(kept))

    def kept_bytes(self, page: object) -> int:
        return self._kept_bytes.get(page, 0)

    def forget(self, page: object) -> None:
        for task in self._reading.pop(page, ()):
            task.cancel()
        self._requested.pop(page, None)
        self._committed.pop(page, None)
        self._kept.pop(page, None)
        self._kept_bytes.pop(page, None)
        self._floors.pop(page, None)
        self._navigations.pop(page, None)

    def reset(self) -> None:
        for reading in self._reading.values():
            for task in reading:
                task.cancel()
        self._reading.clear()
        self._requested.clear()
        self._committed.clear()
        self._kept.clear()
        self._kept_bytes.clear()
        self._floors.clear()
        self._navigations.clear()

    async def _read(
        self,
        page: object,
        sequence: int,
        url: str,
        read_body: Callable[[], Awaitable[object]],
    ) -> None:
        try:
            body = await read_body()
        except Exception:  # noqa: BLE001
            return
        if not isinstance(body, bytes) or len(body) > self._max_body_bytes:
            return
        try:
            content = await asyncio.to_thread(redacted_json, body)
        except (ValueError, RecursionError):
            return
        if page not in self._reading or sequence < self._floors.get(page, 0):
            return
        self._keep(
            page, DriverJsonResponse(sequence, safe_url(url), len(body), content)
        )

    def _keep(self, page: object, captured: DriverJsonResponse) -> None:
        if len(captured.content) > self._max_bytes:
            return
        kept = self._kept.setdefault(page, {})
        kept[captured.sequence] = captured
        self._kept_bytes[page] = self.kept_bytes(page) + len(captured.content)
        while len(kept) > self._max_entries or self.kept_bytes(page) > self._max_bytes:
            self._drop(page, min(kept))

    def _drop(self, page: object, sequence: int) -> None:
        kept = self._kept.get(page)
        if kept is None:
            return
        dropped = kept.pop(sequence, None)
        if dropped is not None:
            self._kept_bytes[page] = self.kept_bytes(page) - len(dropped.content)


def _too_long(length: object, limit: int) -> bool:
    with contextlib.suppress(TypeError, ValueError):
        return int(str(length)) > limit
    return False
