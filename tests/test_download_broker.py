from __future__ import annotations

import json
import stat
import tempfile
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.downloads import DownloadedFile, DownloadFailure
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.journal import SQLiteJournal
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)

SENTINEL = b"download-sentinel-4b9e21"
NAME = "statement-sentinel.csv"


class BrokerDownloadTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)
        self.target = object()
        self.driver = FakeDriver()
        self.driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/statements",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "link", "Download statement", target=self.target
                    ),
                )
            ),
        )

    def tearDown(self) -> None:
        self._temporary.cleanup()

    @contextmanager
    def running(self) -> Iterator[None]:
        broker = Broker(
            self.root / "broker.sock",
            driver=self.driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=lambda: SQLiteJournal.open(self.root / "journal"),
        )
        with RunningBroker(broker):
            run_cli(self.root, ("snapshot", "-i"))
            yield

    def result(self, *arguments: str) -> dict[str, object]:
        completed = run_cli(self.root, (*arguments, "--json"))
        self.assertEqual(0, completed.returncode, completed.stdout + completed.stderr)
        return json.loads(completed.stdout)["result"]

    def pending(self, *downloads: DownloadedFile) -> None:
        self.driver.pending_downloads["tab-1"] = list(downloads)

    def test_a_click_stores_the_file_owner_only_and_reports_it(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")

        (download,) = report["downloads"]
        path = Path(download.pop("path"))
        self.assertEqual({"name": NAME, "type": "text/csv", "size": 24}, download)
        self.assertEqual(True, report["changed"])
        self.assertEqual(self.root / "downloads", path.parent)
        self.assertRegex(path.name, rf"\A[0-9a-f]{{32}}-{NAME}\Z")
        self.assertEqual(SENTINEL, path.read_bytes())
        self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
        self.assertEqual(0o700, stat.S_IMODE(path.parent.lstat().st_mode))

    def test_neither_contents_nor_names_reach_the_journal(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("click", "@e1")
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            self.result("open", "https://example.test/statement.csv")

        journal = b"".join(
            path.read_bytes()
            for path in (self.root / "journal").rglob("*")
            if path.is_file()
        )
        self.assertNotIn(SENTINEL, journal)
        self.assertNotIn(NAME.encode(), journal)

    def test_open_reports_the_download_beside_the_tab(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            shown = run_cli(self.root, ("open", "https://example.test/statement.csv"))

        self.assertEqual(0, shown.returncode, shown.stderr)
        lines = shown.stdout.splitlines()
        self.assertEqual("tab_id: tab-1", lines[0])
        self.assertRegex(
            lines[-1],
            rf'\Adownloaded: {self.root}/downloads/[0-9a-f]{{32}}-{NAME} "{NAME}" '
            r"text/csv 24 bytes\Z",
        )

    def test_a_failed_download_is_reported_without_a_file(self) -> None:
        with self.running():
            self.pending(
                DownloadedFile(
                    "big.bin",
                    "application/octet-stream",
                    failure=DownloadFailure.TOO_LARGE,
                )
            )
            report = self.result("click", "@e1")

        self.assertEqual(
            [
                {
                    "name": "big.bin",
                    "type": "application/octet-stream",
                    "error": "too_large",
                }
            ],
            report["downloads"],
        )
        self.assertEqual([], list((self.root / "downloads").iterdir()))

    def test_a_download_is_unstored_when_storage_is_unavailable(self) -> None:
        (self.root / "downloads").write_bytes(b"")
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")

        self.assertEqual(
            [{"name": NAME, "type": "text/csv", "error": "unstored"}],
            report["downloads"],
        )

    def test_a_downloaded_file_cannot_be_uploaded_back_out(self) -> None:
        with self.running():
            self.pending(DownloadedFile(NAME, "text/csv", SENTINEL))
            report = self.result("click", "@e1")
            (download,) = report["downloads"]
            refused = run_cli(self.root, ("upload", "@e1", str(download["path"])))

        self.assertEqual(1, refused.returncode)
        self.assertIn("sensitive_input", refused.stderr)

    def test_the_wait_for_downloads_takes_at_most_half_the_time_left(self) -> None:
        with self.running():
            self.result("click", "@e1", "--timeout", "8s")

        ((tab_id, timeout_ms),) = self.driver.download_waits
        self.assertEqual("tab-1", tab_id)
        self.assertTrue(3000 < timeout_ms <= 4000, timeout_ms)


if __name__ == "__main__":
    unittest.main()
