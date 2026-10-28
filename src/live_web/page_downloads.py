from __future__ import annotations

import asyncio
import contextlib
import os
from collections import OrderedDict, deque
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Final

from .downloads import (
    DOWNLOAD_MAX_BYTES,
    DownloadedFile,
    DownloadFailure,
    download_name,
    download_type,
)

MAX_PENDING_DOWNLOADS_PER_TAB: Final[int] = 8
MAX_REMEMBERED_TYPES_PER_PAGE: Final[int] = 16
DOWNLOAD_POLL_SECONDS: Final[float] = 0.05


@dataclass(frozen=True)
class _Pending:
    page: object
    download: Any
    finished: asyncio.Task[DownloadFailure | None]


class PageDownloads:
    def __init__(
        self,
        *,
        max_bytes: int = DOWNLOAD_MAX_BYTES,
        poll_seconds: float = DOWNLOAD_POLL_SECONDS,
    ) -> None:
        self._max_bytes = max_bytes
        self._poll_seconds = poll_seconds
        self._pending: dict[str, deque[_Pending]] = {}
        self._arrivals: dict[str, asyncio.Event] = {}
        self._types: dict[object, OrderedDict[str, str]] = {}
        self._discards: set[asyncio.Task[None]] = set()

    def response(self, page: object, response: Any) -> None:
        try:
            if response.request.resource_type != "document":
                return
            url = str(response.url)
            declared = response.headers.get("content-type")
        except Exception:  # noqa: BLE001
            return
        if not isinstance(declared, str):
            return
        types = self._types.setdefault(page, OrderedDict())
        types.pop(url, None)
        types[url] = declared
        while len(types) > MAX_REMEMBERED_TYPES_PER_PAGE:
            types.popitem(last=False)

    def started(self, tab_id: str, page: object, download: Any) -> None:
        queue = self._pending.setdefault(tab_id, deque())
        if len(queue) >= MAX_PENDING_DOWNLOADS_PER_TAB:
            self.discard(download)
            return
        queue.append(
            _Pending(page, download, asyncio.ensure_future(self._follow(download)))
        )
        self._arrival(tab_id).set()

    async def wait_started(self, tab_id: str, timeout_s: float) -> bool:
        if self._pending.get(tab_id):
            return True
        with contextlib.suppress(TimeoutError):
            await asyncio.wait_for(self._arrival(tab_id).wait(), timeout_s)
        return bool(self._pending.get(tab_id))

    async def take(self, tab_id: str, timeout_s: float) -> tuple[DownloadedFile, ...]:
        queue = self._pending.pop(tab_id, None)
        self._arrivals.pop(tab_id, None)
        if not queue:
            return ()
        await asyncio.wait(
            [pending.finished for pending in queue], timeout=max(0.0, timeout_s)
        )
        return tuple([await self._collect(pending) for pending in queue])

    def forget(self, page: object, tab_id: str | None) -> None:
        self._types.pop(page, None)
        if tab_id is None:
            return
        self._arrivals.pop(tab_id, None)
        for pending in self._pending.pop(tab_id, ()):
            pending.finished.cancel()
            self.discard(pending.download)

    def reset(self) -> None:
        for queue in self._pending.values():
            for pending in queue:
                pending.finished.cancel()
        self._pending.clear()
        self._arrivals.clear()
        self._types.clear()

    def _arrival(self, tab_id: str) -> asyncio.Event:
        return self._arrivals.setdefault(tab_id, asyncio.Event())

    async def _follow(self, download: Any) -> DownloadFailure | None:
        finished = asyncio.ensure_future(download.failure())
        try:
            while True:
                done, _ = await asyncio.wait({finished}, timeout=self._poll_seconds)
                if done:
                    return None if finished.result() is None else DownloadFailure.FAILED
                if _partial_size(download) > self._max_bytes:
                    with contextlib.suppress(Exception):
                        await download.cancel()
                    return DownloadFailure.TOO_LARGE
        except Exception:  # noqa: BLE001
            return DownloadFailure.FAILED
        finally:
            if not finished.done():
                finished.cancel()
            await asyncio.gather(finished, return_exceptions=True)

    async def _collect(self, pending: _Pending) -> DownloadedFile:
        download = pending.download
        name = download_name(str(download.suggested_filename))
        declared = self._types.get(pending.page, {}).get(str(download.url))
        mime_type = download_type(declared, name)
        failure: DownloadFailure | None
        if not pending.finished.done():
            pending.finished.cancel()
            await asyncio.gather(pending.finished, return_exceptions=True)
            with contextlib.suppress(Exception):
                await download.cancel()
            failure = DownloadFailure.UNFINISHED
        elif pending.finished.cancelled() or pending.finished.exception() is not None:
            failure = DownloadFailure.FAILED
        else:
            failure = pending.finished.result()
        content = b""
        if failure is None:
            try:
                path = await download.path()
                read = await asyncio.to_thread(_read_bounded, path, self._max_bytes)
            except Exception:  # noqa: BLE001
                failure = DownloadFailure.FAILED
            else:
                if read is None:
                    failure = DownloadFailure.TOO_LARGE
                else:
                    content = read
        with contextlib.suppress(Exception):
            await download.delete()
        if failure is not None:
            return DownloadedFile(name, mime_type, failure=failure)
        return DownloadedFile(name, mime_type, content)

    def discard(self, download: Any) -> None:
        async def discard() -> None:
            with contextlib.suppress(Exception):
                await download.cancel()
            with contextlib.suppress(Exception):
                await download.delete()

        task = asyncio.ensure_future(discard())
        self._discards.add(task)
        task.add_done_callback(self._discards.discard)


def _partial_size(download: Any) -> int:
    impl = getattr(download, "_impl_obj", download)
    artifact = getattr(impl, "_artifact", None)
    path = getattr(artifact, "absolute_path", None)
    if not isinstance(path, str):
        return 0
    try:
        return os.stat(path).st_size
    except OSError:
        return 0


def _read_bounded(path: Path, max_bytes: int) -> bytes | None:
    descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    with os.fdopen(descriptor, "rb") as file:
        content = file.read(max_bytes + 1)
    return None if len(content) > max_bytes else content
