"""Public broker contract for one-failure forensic capture."""

import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from live_web.journal import (
    CaptureEvent,
    CapturePhase,
    JournalQuery,
    QueryScope,
    SQLiteJournal,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    open_command_request,
    receive_message,
)


class FailingTitleDriver(FakeDriver):
    fail = False

    async def get_title(self, tab_id: str) -> str:
        if self.fail:
            raise RuntimeError("private failure text")
        return await super().get_title(tab_id)


class CaptureBrokerTests(unittest.TestCase):
    credential = "e5" * 32
    request_number = 0

    def request(self, socket: Path, credential: str, operation: str, arguments=None):
        self.request_number += 1
        with open_command_request(
            socket,
            credential,
            request_id=f"capture-test-{self.request_number}",
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def broker(self, root, driver, wall_clock):
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="tester",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            ),
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=lambda: SQLiteJournal.open(root / "journal"),
            capture_dir=root / "capture",
            wall_clock=wall_clock,
        )

    def test_matching_failure_stores_one_private_artifact_and_no_page_data_in_journal(
        self,
    ):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            now = datetime(2026, 1, 1, tzinfo=UTC)
            driver = FailingTitleDriver()
            driver.page_snapshot = DriverPageSnapshot(
                "https://example.test/private",
                DriverSnapshotDocument(
                    (
                        DriverAccessibilityNode(
                            "heading", name="CAPTURE_SECRET", target=object()
                        ),
                    )
                ),
            )
            with RunningBroker(self.broker(root, driver, lambda: now)):
                socket = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                start = self.request(
                    socket,
                    admin,
                    "admin.diagnostics.capture.start",
                    {
                        "operation": "page.get_title",
                        "duration_ms": 60000,
                        "next_failure": True,
                    },
                )
                self.assertEqual("succeeded", start["status"])
                self.assertIn("authenticated page data", str(start["result"]))
                self.assertEqual(
                    "succeeded",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                self.assertEqual(
                    "failed",
                    self.request(
                        socket, self.credential, "page.read", {"ref": "@e999"}
                    )["status"],
                )
                self.assertTrue(
                    self.request(socket, admin, "admin.diagnostics.capture.status")[
                        "result"
                    ]["active"]  # type: ignore[index]
                )
                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                files = list((root / "capture").iterdir())
                self.assertEqual(1, len(files))
                self.assertEqual(0o700, (root / "capture").stat().st_mode & 0o777)
                self.assertEqual(0o600, files[0].stat().st_mode & 0o777)
                self.assertIn("CAPTURE_SECRET", files[0].read_text())
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertIsInstance(status["result"], dict)
                self.assertFalse(status["result"]["active"])  # type: ignore[index]
                export = self.request(socket, admin, "admin.logs.export")
                self.assertNotIn("CAPTURE_SECRET", str(export))
            journal = SQLiteJournal.open(root / "journal")
            events = [
                r.event
                for r in journal.query(
                    QueryScope.administrator(), JournalQuery(limit=100)
                ).records
            ]
            journal.close()
            self.assertEqual(
                1,
                sum(
                    isinstance(e, CaptureEvent) and e.phase is CapturePhase.COMPLETED
                    for e in events
                ),
            )
            self.assertNotIn(
                "CAPTURE_SECRET",
                (root / "journal" / "operational-journal.sqlite3")
                .read_bytes()
                .decode("utf-8", errors="ignore"),
            )
            self.assertEqual(
                files[0].name,
                str(
                    next(
                        e.artifact_id
                        for e in events
                        if isinstance(e, CaptureEvent)
                        and e.phase is CapturePhase.COMPLETED
                    )
                ).replace("-", ""),
            )
            with RunningBroker(
                self.broker(root, FakeDriver(), lambda: now + timedelta(days=1)),
                start_browser=False,
            ):
                self.assertFalse(files[0].exists())
                status = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin.diagnostics.capture.status",
                )
                self.assertFalse(status["result"]["active"])  # type: ignore[index]

    def test_capture_storage_failure_does_not_fail_healthy_journal(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FailingTitleDriver()
            driver.page_snapshot = DriverPageSnapshot(
                "https://example.test/private", DriverSnapshotDocument(())
            )
            with RunningBroker(
                self.broker(root, driver, lambda: datetime(2026, 1, 1, tzinfo=UTC))
            ):
                socket = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                (root / "capture").rename(root / "capture-stash")
                (root / "capture").symlink_to(
                    root / "capture-stash", target_is_directory=True
                )
                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual(
                    "succeeded", self.request(socket, admin, "admin.status")["status"]
                )
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertFalse(status["result"]["active"])  # type: ignore[index]
            journal = SQLiteJournal.open(root / "journal")
            events = [
                r.event
                for r in journal.query(
                    QueryScope.administrator(), JournalQuery(limit=100)
                ).records
            ]
            journal.close()
            self.assertEqual(
                1,
                sum(
                    isinstance(e, CaptureEvent) and e.phase is CapturePhase.FAILED
                    for e in events
                ),
            )
            self.assertNotIn(
                b"private failure text",
                (root / "journal" / "operational-journal.sqlite3").read_bytes(),
            )

    def test_expiry_and_stop_leave_no_active_configuration(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            now = [datetime(2026, 1, 1, tzinfo=UTC)]
            driver = FailingTitleDriver()
            with RunningBroker(self.broker(root, driver, lambda: now[0])):
                socket = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 1000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                now[0] += timedelta(seconds=2)
                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertIsInstance(status["result"], dict)
                self.assertFalse(status["result"]["active"])  # type: ignore[index]
                self.assertEqual(
                    "succeeded",
                    self.request(socket, admin, "admin.diagnostics.capture.stop")[
                        "status"
                    ],
                )
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                self.assertEqual(1, len(list((root / "capture").iterdir())))
                purged = self.request(socket, admin, "admin.diagnostics.capture.purge")
                self.assertEqual(1, purged["result"]["purged"])  # type: ignore[index]
                self.assertEqual([], list((root / "capture").iterdir()))
