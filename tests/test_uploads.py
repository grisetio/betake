from __future__ import annotations

import base64
import os
import tempfile
import unittest
from pathlib import Path

from live_web.authority import AdministratorCredential
from live_web.broker import Broker
from live_web.cli import parse_command
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.journal import SQLiteJournal
from live_web.uploads import UPLOAD_MAX_BYTES, UploadFile, is_upload, read_upload
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    run_cli,
)

SENTINEL = b"upload-sentinel-7d1c0a"


class ReadUploadTests(unittest.TestCase):
    def setUp(self) -> None:
        self._temporary = tempfile.TemporaryDirectory()
        self.root = Path(self._temporary.name)

    def tearDown(self) -> None:
        self._temporary.cleanup()

    def test_a_file_is_sent_by_name_resolved_path_and_content(self) -> None:
        photo = self.root / "photo.png"
        photo.write_bytes(b"png bytes")
        link = self.root / "link.png"
        link.symlink_to(photo)

        upload = read_upload(str(link))

        self.assertEqual("link.png", upload["name"])
        self.assertEqual(os.path.realpath(photo), upload["path"])
        self.assertEqual(b"png bytes", base64.b64decode(upload["content"]))
        self.assertTrue(is_upload(upload))

    def test_only_readable_regular_files_within_the_limit_are_read(self) -> None:
        large = self.root / "large.bin"
        with large.open("wb") as file:
            file.truncate(UPLOAD_MAX_BYTES + 1)
        fifo = self.root / "pipe"
        os.mkfifo(fifo)
        cases = {
            self.root / "missing.png": "FILE cannot be read",
            self.root: "FILE must be a regular file",
            fifo: "FILE must be a regular file",
            large: f"FILE must not exceed {UPLOAD_MAX_BYTES} bytes",
        }
        for path, message in cases.items():
            with self.subTest(path=path.name):
                with self.assertRaises(ValueError) as raised:
                    read_upload(str(path))
                self.assertIn(message, str(raised.exception))

    def test_the_cli_reads_the_file_into_the_request(self) -> None:
        photo = self.root / "photo.png"
        photo.write_bytes(b"png")

        parsed = parse_command(["upload", "@e2", str(photo)])

        self.assertEqual("@e2", parsed.arguments["ref"])
        self.assertEqual(read_upload(str(photo)), parsed.arguments["file"])
        with self.assertRaises(ValueError) as raised:
            parse_command(["upload", "@e2", str(self.root / "missing.png")])
        self.assertIn("FILE cannot be read", str(raised.exception))

    def test_malformed_uploads_are_refused_on_the_wire(self) -> None:
        valid = {"name": "a.png", "path": "/tmp/a.png", "content": "cG5n"}
        self.assertTrue(is_upload(valid))
        for change in (
            {"name": ""},
            {"name": ".."},
            {"name": "dir/a.png"},
            {"name": "a" * 256},
            {"path": "relative/a.png"},
            {"content": "A" * (4 * -(-UPLOAD_MAX_BYTES // 3) + 4)},
            {"extra": True},
        ):
            with self.subTest(change=change):
                self.assertFalse(is_upload({**valid, **change}))


class BrokerUploadTests(unittest.TestCase):
    def test_uploads_reach_the_driver_but_never_the_journal(self) -> None:
        target = object()
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/profile",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Profile photo", target=target, interactive=True
                    ),
                )
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            uploads = root / "uploads"
            uploads.mkdir()
            photo = uploads / "photo.png"
            photo.write_bytes(SENTINEL)
            protected = root / "data"
            protected.mkdir()
            secret = protected / "cookies.sqlite"
            secret.write_bytes(SENTINEL)
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                administrator_credentials=(
                    AdministratorCredential.create(
                        principal="test-administrator",
                        credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    ),
                ),
                journal_factory=lambda: SQLiteJournal.open(root / "journal"),
                protected_paths=(protected,),
            )
            with RunningBroker(broker):
                run_cli(root, ("snapshot", "-i"))
                uploaded = run_cli(root, ("upload", "@e1", str(photo)))
                refused = run_cli(root, ("upload", "@e1", str(secret)))

            journal = b"".join(
                path.read_bytes()
                for path in (root / "journal").rglob("*")
                if path.is_file()
            )

        self.assertEqual(0, uploaded.returncode, uploaded.stderr)
        self.assertEqual(1, refused.returncode)
        self.assertIn("sensitive_input", refused.stderr)
        self.assertEqual(
            [("upload", "tab-1", target, UploadFile("photo.png", SENTINEL))],
            driver.action_calls,
        )
        self.assertNotIn(SENTINEL, journal)
        self.assertNotIn(base64.b64encode(SENTINEL), journal)
        self.assertNotIn(b"photo.png", journal)


if __name__ == "__main__":
    unittest.main()
