from __future__ import annotations

import asyncio
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace

from live_web.downloads import DownloadedFile, DownloadFailure
from live_web.page_downloads import MAX_PENDING_DOWNLOADS_PER_TAB, PageDownloads

PAGE = object()


class FakeDownload:
    def __init__(
        self,
        directory: Path,
        name: str,
        url: str = "http://127.0.0.1/file",
        *,
        content: bytes = b"",
    ) -> None:
        self.suggested_filename = name
        self.url = url
        self.file = directory / f"{len(list(directory.iterdir()))}.partial"
        self.file.write_bytes(content)
        self._artifact = SimpleNamespace(absolute_path=str(self.file))
        self.done: asyncio.Future[str | None] = (
            asyncio.get_running_loop().create_future()
        )
        self.cancelled = False
        self.deleted = False

    def grow(self, content: bytes) -> None:
        with self.file.open("ab") as file:
            file.write(content)

    def finish(self, failure: str | None = None) -> None:
        self.done.set_result(failure)

    async def failure(self) -> str | None:
        return await asyncio.shield(self.done)

    async def path(self) -> Path:
        if await self.failure() is not None:
            raise RuntimeError("download failed")
        return self.file

    async def cancel(self) -> None:
        self.cancelled = True
        if not self.done.done():
            self.done.set_result("canceled")

    async def delete(self) -> None:
        self.deleted = True
        self.file.unlink(missing_ok=True)


def response(url: str, content_type: str, resource_type: str = "document") -> object:
    return SimpleNamespace(
        url=url,
        headers={"content-type": content_type},
        request=SimpleNamespace(resource_type=resource_type),
    )


class PageDownloadsTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.directory = Path(self._temporary.name)
        self.downloads = PageDownloads(max_bytes=64, poll_seconds=0.005)

    def tearDown(self) -> None:
        self._temporary.cleanup()

    async def test_a_finished_download_is_read_named_typed_and_deleted(self) -> None:
        download = FakeDownload(
            self.directory, "../Statement März.csv", content=b"date,amount\n"
        )
        self.downloads.response(PAGE, response(download.url, "text/csv; charset=utf-8"))
        self.downloads.started("tab-1", PAGE, download)
        download.finish()

        taken = await self.downloads.take("tab-1", 1)

        self.assertEqual(
            (DownloadedFile("Statement_Marz.csv", "text/csv", b"date,amount\n"),),
            taken,
        )
        self.assertTrue(download.deleted)
        self.assertEqual((), await self.downloads.take("tab-1", 1))

    async def test_the_type_is_guessed_from_the_name_without_a_document_response(
        self,
    ) -> None:
        download = FakeDownload(self.directory, "invoice.txt", "blob:x", content=b"x")
        self.downloads.response(PAGE, response("blob:x", "text/html", "fetch"))
        self.downloads.started("tab-1", PAGE, download)
        download.finish()

        (taken,) = await self.downloads.take("tab-1", 1)

        self.assertEqual("text/plain", taken.mime_type)

    async def test_a_download_past_the_limit_is_cancelled_while_it_runs(self) -> None:
        download = FakeDownload(self.directory, "big.bin", content=b"x" * 32)
        self.downloads.started("tab-1", PAGE, download)
        download.grow(b"x" * 33)

        (taken,) = await self.downloads.take("tab-1", 1)

        self.assertEqual(DownloadFailure.TOO_LARGE, taken.failure)
        self.assertEqual(b"", taken.content)
        self.assertTrue(download.cancelled)
        self.assertFalse(download.file.exists())

    async def test_a_finished_file_past_the_limit_is_refused(self) -> None:
        download = FakeDownload(self.directory, "big.bin")
        download._artifact = SimpleNamespace()
        self.downloads.started("tab-1", PAGE, download)
        download.grow(b"x" * 65)
        download.finish()

        (taken,) = await self.downloads.take("tab-1", 1)

        self.assertEqual(DownloadFailure.TOO_LARGE, taken.failure)
        self.assertTrue(download.deleted)

    async def test_a_failed_download_reports_its_failure(self) -> None:
        download = FakeDownload(self.directory, "report.pdf")
        self.downloads.started("tab-1", PAGE, download)
        download.finish("network error")

        taken = await self.downloads.take("tab-1", 1)

        self.assertEqual(
            (
                DownloadedFile(
                    "report.pdf", "application/pdf", failure=DownloadFailure.FAILED
                ),
            ),
            taken,
        )

    async def test_a_download_still_running_when_the_wait_ends_is_cancelled(
        self,
    ) -> None:
        download = FakeDownload(self.directory, "slow.zip", content=b"x")
        self.downloads.started("tab-1", PAGE, download)

        (taken,) = await self.downloads.take("tab-1", 0.02)

        self.assertEqual(DownloadFailure.UNFINISHED, taken.failure)
        self.assertTrue(download.cancelled)
        self.assertTrue(download.deleted)

    async def test_wait_started_sees_a_download_that_arrives_later(self) -> None:
        download = FakeDownload(self.directory, "a.txt")
        asyncio.get_running_loop().call_later(
            0.01, self.downloads.started, "tab-1", PAGE, download
        )

        self.assertTrue(await self.downloads.wait_started("tab-1", 1))
        self.assertFalse(await self.downloads.wait_started("tab-2", 0.01))
        download.finish()
        await self.downloads.take("tab-1", 1)

    async def test_downloads_past_the_tab_limit_and_of_a_closed_tab_are_discarded(
        self,
    ) -> None:
        kept = [
            FakeDownload(self.directory, f"{index}.txt")
            for index in range(MAX_PENDING_DOWNLOADS_PER_TAB)
        ]
        for download in kept:
            self.downloads.started("tab-1", PAGE, download)
        extra = FakeDownload(self.directory, "extra.txt")
        self.downloads.started("tab-1", PAGE, extra)

        self.downloads.forget(PAGE, "tab-1")
        await asyncio.sleep(0.02)

        self.assertTrue(all(download.cancelled for download in (*kept, extra)))
        self.assertTrue(all(download.deleted for download in (*kept, extra)))
        self.assertEqual((), await self.downloads.take("tab-1", 1))


if __name__ == "__main__":
    unittest.main()
