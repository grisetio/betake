from __future__ import annotations

import asyncio
import tempfile
import unittest
from collections.abc import Mapping
from pathlib import Path

from betake.downloads import DownloadedFile, DownloadFailure
from betake.driver import DownloadWait
from betake.firefox_downloads import (
    DOWNLOAD_AWAIT_COMMAND,
    DOWNLOAD_FOLDER,
    FirefoxDownloads,
)

CONTENT = b"late-download-sentinel"


class Downloads(FirefoxDownloads):
    def __init__(self, profile: Path) -> None:
        self._downloads = {}
        self._awaited = {}
        self._discards = set()
        self._download_session = 0
        self._download_started_handler = None
        self.profile = profile
        self.calls: list[tuple[str, dict[str, object]]] = []
        self.started: list[str] = []
        self.start_during_wait: tuple[str, str] | None = None
        self.loading: object = None

    @property
    def _profile_dir(self) -> Path:
        return self.profile

    def _handle(self, tab_id: str) -> str:
        return f"handle-{tab_id}"

    async def _call(
        self, method: str, params: Mapping[str, object] | None = None
    ) -> object:
        self.calls.append((method, dict(params or {})))
        if method == DOWNLOAD_AWAIT_COMMAND and self.start_during_wait is not None:
            tab_id, handle = self.start_during_wait
            self.start(tab_id, handle)
        return {"started": False, "loading": self.loading}

    def start(self, tab_id: str, handle: str) -> None:
        self._on_download_started(
            tab_id,
            {"download": handle, "filename": "report.csv", "declared": "text/csv"},
        )

    def finish(self, handle: str) -> None:
        folder = self.profile / DOWNLOAD_FOLDER
        folder.mkdir(exist_ok=True)
        path = folder / f"download-{handle}"
        path.write_bytes(CONTENT)
        self._on_download_finished({"download": handle, "path": str(path)})


class FirefoxDownloadTests(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self) -> None:
        self._directory = tempfile.TemporaryDirectory()
        self.downloads = Downloads(Path(self._directory.name))

    async def asyncTearDown(self) -> None:
        await self.downloads._reset_downloads()
        self._directory.cleanup()

    async def test_a_start_is_announced_to_the_handler(self) -> None:
        self.downloads.set_download_started_handler(self.downloads.started.append)
        self.downloads.start("tab-1", "1")
        self.assertEqual(["tab-1"], self.downloads.started)

    async def test_a_closed_tabs_download_waits_for_its_collector(self) -> None:
        self.downloads.set_download_started_handler(self.downloads.started.append)
        self.downloads.start("tab-1", "1")
        self.downloads._forget_downloads("tab-1")
        self.downloads.finish("1")

        taken = await self.downloads.take_downloads("tab-1", timeout_ms=1_000)

        self.assertEqual((DownloadedFile("report.csv", "text/csv", CONTENT),), taken)

    async def test_without_a_collector_a_closed_tabs_download_is_discarded(
        self,
    ) -> None:
        self.downloads.start("tab-1", "1")
        self.downloads._forget_downloads("tab-1")
        await asyncio.gather(*self.downloads._discards)

        self.assertEqual((), await self.downloads.take_downloads("tab-1", timeout_ms=0))
        self.assertIn(("download_discard", {"download": "1"}), self.downloads.calls)

    async def test_a_download_cut_off_by_a_browser_reset_is_reported_failed(
        self,
    ) -> None:
        self.downloads.start("tab-1", "1")
        taking = asyncio.ensure_future(
            self.downloads.take_downloads("tab-1", timeout_ms=5_000)
        )
        await asyncio.sleep(0)
        for pending in self.downloads._awaited.values():
            pending.finished.cancel()

        (taken,) = await taking

        self.assertEqual(DownloadFailure.FAILED, taken.failure)

    async def test_an_unreadable_download_is_reported_failed_and_dropped(
        self,
    ) -> None:
        self.downloads.start("tab-1", "1")
        self.downloads.start("tab-1", "2")
        unreadable = str(self.downloads.profile / DOWNLOAD_FOLDER / "download-1\0")
        self.downloads._on_download_finished({"download": "1", "path": unreadable})
        self.downloads.finish("2")

        taken = await self.downloads.take_downloads("tab-1", timeout_ms=1_000)

        self.assertEqual(
            (DownloadFailure.FAILED, None), tuple(item.failure for item in taken)
        )
        self.assertEqual(CONTENT, taken[1].content)
        for handle in ("1", "2"):
            self.assertIn(
                ("download_discard", {"download": handle}), self.downloads.calls
            )

    async def test_the_wait_asks_the_browser_only_when_nothing_has_started(
        self,
    ) -> None:
        self.downloads.start_during_wait = ("tab-1", "1")
        self.assertEqual(
            DownloadWait(started=True),
            await self.downloads.await_download("tab-1", since_ms=40, timeout_ms=900),
        )
        self.assertEqual(
            DownloadWait(started=True),
            await self.downloads.await_download("tab-1", since_ms=40, timeout_ms=900),
        )
        self.downloads.start_during_wait = None
        self.assertEqual(
            DownloadWait(started=False),
            await self.downloads.await_download("tab-2", since_ms=-5, timeout_ms=-1),
        )

        self.assertEqual(
            [
                (
                    DOWNLOAD_AWAIT_COMMAND,
                    {"tab": "handle-tab-1", "sinceMs": 40, "waitMs": 900},
                ),
                (
                    DOWNLOAD_AWAIT_COMMAND,
                    {"tab": "handle-tab-2", "sinceMs": 0, "waitMs": 0},
                ),
            ],
            self.downloads.calls,
        )

    async def test_the_wait_passes_on_a_page_load_still_pending_and_nothing_else(
        self,
    ) -> None:
        for loading, expected in (
            ("http://127.0.0.1:9/slow", "http://127.0.0.1:9/slow"),
            (None, None),
            (7, None),
        ):
            with self.subTest(loading=loading):
                self.downloads.loading = loading
                self.assertEqual(
                    DownloadWait(started=False, loading=expected),
                    await self.downloads.await_download(
                        "tab-1", since_ms=0, timeout_ms=10
                    ),
                )


if __name__ == "__main__":
    unittest.main()
