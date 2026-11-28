from __future__ import annotations

import base64
import builtins
import functools
import os
import tempfile
import unittest
from pathlib import Path
from typing import Any
from unittest import mock

from betake.broker import Broker
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    VisibleInputMarker,
)
from betake.journal import SQLiteJournal
from betake.uploads import UploadFile
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    bytes_under,
    exported_logs,
    open_command_request,
    receive_message,
    run_cli,
)

SENTINEL = b"upload-sentinel-7d1c0a"


def driver_with_upload_button(target: object) -> FakeDriver:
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
    return driver


class _FailingUploadDriver(FakeDriver):
    async def upload(
        self,
        tab_id: str,
        file: UploadFile,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        raise RuntimeError("the page rejected the file")


class BrokerUploadTests(unittest.TestCase):
    def test_uploads_reach_the_driver_but_never_the_journal(self) -> None:
        target = object()
        driver = driver_with_upload_button(target)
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

    def test_the_broker_uses_only_the_content_the_cli_sends(self) -> None:
        target = object()
        driver = driver_with_upload_button(target)
        opened: list[str] = []
        real_builtin_open = builtins.open
        real_os_open = os.open

        def recording_builtin_open(file: Any, *args: Any, **kwargs: Any) -> Any:
            opened.append(os.fsdecode(file))
            return real_builtin_open(file, *args, **kwargs)

        def recording_os_open(path: Any, *args: Any, **kwargs: Any) -> int:
            opened.append(os.fsdecode(path))
            return real_os_open(path, *args, **kwargs)

        def recording_path_open(path: Path, *args: Any, **kwargs: Any) -> Any:
            opened.append(str(path))
            return real_builtin_open(path, *args, **kwargs)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            named = root / "named-by-the-agent" / "photo.png"
            named.parent.mkdir()
            named.write_bytes(b"on the broker's disk")
            broker = Broker(root / "broker.sock", driver=driver)
            with RunningBroker(broker):
                run_cli(root, ("snapshot", "-i"))
                with (
                    mock.patch.object(builtins, "open", recording_builtin_open),
                    mock.patch.object(os, "open", recording_os_open),
                    mock.patch.object(Path, "open", recording_path_open),
                    open_command_request(
                        root / "broker.sock",
                        request_id="upload-1",
                        operation="page.upload",
                        arguments={
                            "ref": "@e1",
                            "file": {
                                "name": "photo.png",
                                "path": str(named),
                                "content": base64.b64encode(SENTINEL).decode("ascii"),
                            },
                        },
                    ) as connection,
                ):
                    self.assertEqual("accepted", receive_message(connection)["type"])
                    terminal = receive_message(connection)

        self.assertIn("result", terminal)
        self.assertEqual(
            [("upload", "tab-1", target, UploadFile("photo.png", SENTINEL))],
            driver.action_calls,
        )
        self.assertNotIn(str(named), opened)

    def test_upload_contents_and_names_reach_no_record_after_success_or_failure(
        self,
    ) -> None:
        for driver, exit_code in ((FakeDriver(), 0), (_FailingUploadDriver(), 1)):
            with self.subTest(driver=type(driver).__name__):
                driver.page_snapshot = driver_with_upload_button(object()).page_snapshot
                with (
                    tempfile.TemporaryDirectory() as directory,
                    tempfile.TemporaryDirectory() as source_directory,
                ):
                    root = Path(directory)
                    photo = Path(source_directory) / "private-photo-name.png"
                    photo.write_bytes(SENTINEL)
                    broker = Broker(
                        root / "broker.sock",
                        driver=driver,
                        journal_factory=functools.partial(
                            SQLiteJournal.open, root / "journal"
                        ),
                    )
                    with RunningBroker(broker):
                        run_cli(root, ("snapshot", "-i"))
                        uploaded = run_cli(root, ("upload", "@e1", str(photo)))
                        exported = exported_logs(root)

                    records = exported + bytes_under(root)

                self.assertEqual(exit_code, uploaded.returncode, uploaded.stderr)
                self.assertIn(b"page.upload", exported)
                self.assertNotIn(SENTINEL, records)
                self.assertNotIn(base64.b64encode(SENTINEL), records)
                self.assertNotIn(photo.name.encode(), records)


if __name__ == "__main__":
    unittest.main()
