from __future__ import annotations

import asyncio
import contextlib
import os
from collections.abc import Mapping
from dataclasses import dataclass
from pathlib import Path
from typing import TYPE_CHECKING, Final

from .downloads import (
    DOWNLOAD_MAX_BYTES,
    MAX_PENDING_DOWNLOADS_PER_TAB,
    DownloadedFile,
    DownloadFailure,
    download_name,
    download_type,
    read_bounded,
)
from .driver import DownloadWait

if TYPE_CHECKING:
    from .driver import DownloadStartedHandler

DOWNLOAD_EXPERIMENT_FILES: Final = ("downloads_schema.json", "downloads_parent.js")
DOWNLOAD_STARTED_EVENT: Final = "download_started"
DOWNLOAD_FINISHED_EVENT: Final = "download_finished"
DOWNLOAD_FOLDER: Final = "betake-downloads"
DOWNLOAD_LIMIT_COMMAND: Final = "download_limit"
DOWNLOAD_AWAIT_COMMAND: Final = "download_await"
REPORTED_FAILURES: Final = {
    DownloadFailure.TOO_LARGE.value: DownloadFailure.TOO_LARGE,
}


@dataclass(frozen=True)
class _Pending:
    handle: str
    filename: str
    declared: str
    finished: asyncio.Future[Mapping[str, object]]
    session: int


class FirefoxDownloads:
    if TYPE_CHECKING:

        async def _call(
            self, method: str, params: Mapping[str, object] | None = None
        ) -> object: ...

        @property
        def _profile_dir(self) -> Path: ...

        def _handle(self, tab_id: str) -> str: ...

    _downloads: dict[str, dict[str, _Pending]]
    _awaited: dict[str, _Pending]
    _discards: set[asyncio.Task[None]]
    _download_session: int
    _download_started_handler: DownloadStartedHandler | None

    def set_download_started_handler(self, handler: DownloadStartedHandler) -> None:
        self._download_started_handler = handler

    async def await_download(
        self, tab_id: str, *, since_ms: int, timeout_ms: int
    ) -> DownloadWait:
        if self._downloads.get(tab_id):
            return DownloadWait(started=True)
        waited = await self._call(
            DOWNLOAD_AWAIT_COMMAND,
            {
                "tab": self._handle(tab_id),
                "sinceMs": max(0, since_ms),
                "waitMs": max(0, timeout_ms),
            },
        )
        if self._downloads.get(tab_id):
            return DownloadWait(started=True)
        loading = waited.get("loading") if isinstance(waited, Mapping) else None
        return DownloadWait(
            started=False, loading=loading if isinstance(loading, str) else None
        )

    async def take_downloads(
        self, tab_id: str, *, timeout_ms: int
    ) -> tuple[DownloadedFile, ...]:
        pending = self._downloads.pop(tab_id, None)
        if not pending:
            return ()
        await asyncio.wait(
            [download.finished for download in pending.values()],
            timeout=max(0.0, timeout_ms / 1000),
        )
        return tuple([await self._collect(download) for download in pending.values()])

    def _on_download_started(self, tab_id: str, message: Mapping[str, object]) -> None:
        handle = message.get("download")
        filename, declared = message.get("filename"), message.get("declared")
        if not (
            isinstance(handle, str)
            and isinstance(filename, str)
            and isinstance(declared, str)
        ):
            return
        pending = self._downloads.setdefault(tab_id, {})
        if len(pending) >= MAX_PENDING_DOWNLOADS_PER_TAB:
            self._discard(handle)
            return
        finished: asyncio.Future[Mapping[str, object]] = (
            asyncio.get_running_loop().create_future()
        )
        pending[handle] = self._awaited[handle] = _Pending(
            handle, filename, declared, finished, self._download_session
        )
        if self._download_started_handler is not None:
            self._download_started_handler(tab_id)

    def _on_download_finished(self, message: Mapping[str, object]) -> None:
        handle = message.get("download")
        download = self._awaited.get(handle) if isinstance(handle, str) else None
        if download is not None and not download.finished.done():
            download.finished.set_result(message)

    async def _collect(self, pending: _Pending) -> DownloadedFile:
        name = download_name(pending.filename)
        mime_type = download_type(pending.declared, name)
        if self._awaited.get(pending.handle) is pending:
            del self._awaited[pending.handle]
        try:
            if pending.finished.cancelled():
                return DownloadedFile(name, mime_type, failure=DownloadFailure.FAILED)
            if not pending.finished.done():
                pending.finished.cancel()
                return DownloadedFile(
                    name, mime_type, failure=DownloadFailure.UNFINISHED
                )
            if pending.session != self._download_session:
                return DownloadedFile(name, mime_type, failure=DownloadFailure.FAILED)
            outcome = pending.finished.result()
            failure = outcome.get("failure")
            if failure is not None:
                return DownloadedFile(
                    name,
                    mime_type,
                    failure=REPORTED_FAILURES.get(str(failure), DownloadFailure.FAILED),
                )
            content = await self._read_download(outcome.get("path"))
            if content is None:
                return DownloadedFile(
                    name, mime_type, failure=DownloadFailure.TOO_LARGE
                )
            return DownloadedFile(name, mime_type, content)
        except (OSError, ValueError):
            return DownloadedFile(name, mime_type, failure=DownloadFailure.FAILED)
        finally:
            if pending.session == self._download_session:
                with contextlib.suppress(Exception):
                    await self._call("download_discard", {"download": pending.handle})

    async def _read_download(self, reported: object) -> bytes | None:
        if not isinstance(reported, str):
            raise FileNotFoundError(reported)
        path = Path(reported)
        folder = self._profile_dir / DOWNLOAD_FOLDER
        if os.path.realpath(path.parent) != os.path.realpath(folder):
            raise PermissionError(reported)
        return await asyncio.to_thread(read_bounded, path, DOWNLOAD_MAX_BYTES)

    def _forget_downloads(self, tab_id: str) -> None:
        if self._download_started_handler is not None:
            return
        for handle, pending in self._downloads.pop(tab_id, {}).items():
            self._awaited.pop(handle, None)
            pending.finished.cancel()
            self._discard(handle)

    def _discard(self, handle: str) -> None:
        async def discard() -> None:
            with contextlib.suppress(Exception):
                await self._call("download_discard", {"download": handle})

        task = asyncio.get_running_loop().create_task(discard())
        self._discards.add(task)
        task.add_done_callback(self._discards.discard)

    async def _reset_downloads(self) -> None:
        for pending in self._downloads.values():
            for download in pending.values():
                download.finished.cancel()
        self._downloads.clear()
        self._awaited.clear()
        self._download_session += 1
        tasks = tuple(self._discards)
        for task in tasks:
            task.cancel()
        if tasks:
            await asyncio.gather(*tasks, return_exceptions=True)
        self._discards.clear()
