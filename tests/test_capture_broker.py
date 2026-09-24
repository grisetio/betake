"""Public broker contract for one-failure forensic capture."""

import asyncio
import tempfile
import threading
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path

from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.capture_store import CaptureStore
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


class _ManualClock:
    def __init__(self) -> None:
        self.now = 0.0
        self._waiters: list[tuple[float, asyncio.Event]] = []
        self._watched_deadlines: dict[float, threading.Event] = {}

    def time(self) -> float:
        return self.now

    async def sleep_until(self, deadline: float) -> None:
        if self.now >= deadline:
            return
        waiter = asyncio.Event()
        item = (deadline, waiter)
        self._waiters.append(item)
        watched = self._watched_deadlines.get(deadline)
        if watched is not None:
            watched.set()
        try:
            await waiter.wait()
        finally:
            if item in self._waiters:
                self._waiters.remove(item)

    def watch(self, deadline: float) -> threading.Event:
        watched = threading.Event()
        self._watched_deadlines[deadline] = watched
        return watched

    async def advance_to(self, when: float) -> None:
        if when < self.now:
            raise ValueError("manual clock cannot move backwards")
        self.now = when
        ready = [item for item in self._waiters if item[0] <= when]
        for item in ready:
            self._waiters.remove(item)
            item[1].set()
        await asyncio.sleep(0)
        await asyncio.sleep(0)


class FailingTitleDriver(FakeDriver):
    fail = False

    async def get_title(self, tab_id: str) -> str:
        if self.fail:
            raise RuntimeError("private failure text")
        return await super().get_title(tab_id)


class _BlockingTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_entered = threading.Event()
        self.title_gate = asyncio.Event()

    async def get_title(self, tab_id: str) -> str:
        self.title_entered.set()
        await self.title_gate.wait()
        return await super().get_title(tab_id)


class _BlockingFailingTitleDriver(_BlockingTitleDriver):
    async def get_title(self, tab_id: str) -> str:
        await super().get_title(tab_id)
        raise RuntimeError("private failure text")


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

    def assert_artifact_removed(self, artifact):
        wait = threading.Event()
        for _attempt in range(100):
            if not artifact.exists():
                break
            wait.wait(0.01)
        self.assertFalse(artifact.exists())

    def broker(self, root, driver, wall_clock, *, clock=None):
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
            clock=clock,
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

    def test_administrator_failure_does_not_disarm_workspace_capture(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FailingTitleDriver()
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
                self.assertEqual(
                    "failed",
                    self.request(socket, admin, "page.get_title")["status"],
                )
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertTrue(status["result"]["active"])  # type: ignore[index]

                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, self.credential, "page.get_title")["status"],
                )
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertFalse(status["result"]["active"])  # type: ignore[index]
                self.assertEqual(1, len(list((root / "capture").iterdir())))

    def test_fallback_does_not_read_browser_during_takeover(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = _BlockingFailingTitleDriver()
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
                with open_command_request(
                    socket,
                    self.credential,
                    request_id="capture-during-takeover",
                    operation="page.get_title",
                    arguments={},
                ) as failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(driver.title_entered.wait(2))
                    self.assertEqual(
                        "succeeded",
                        self.request(socket, admin, "admin.takeover.begin")["status"],
                    )
                    driver.title_gate.set()
                    failed_request.settimeout(2)
                    terminal = receive_message(failed_request)
                    self.assertEqual("failed", terminal["status"])
                    self.assertEqual(
                        "browser_crashed",
                        terminal["error"]["code"],  # type: ignore[index]
                    )
                self.assertEqual([], driver.snapshot_calls)
                self.assertEqual([], list((root / "capture").iterdir()))
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertFalse(status["result"]["active"])  # type: ignore[index]
                export = self.request(socket, admin, "admin.logs.export")
                self.assertIn("capture.failed", str(export))
                self.assertNotIn("private failure text", str(export))

    def test_fallback_snapshot_cannot_outlive_execution_deadline(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock = _ManualClock()
            driver = FailingTitleDriver()
            snapshot_gate = driver.block_snapshot()
            driver.fail = True
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: datetime(2026, 1, 1, tzinfo=UTC),
                    clock=clock,
                )
            ) as running:
                socket_path = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                failed_request = open_command_request(
                    socket_path,
                    self.credential,
                    request_id="capture-snapshot-deadline",
                    operation="page.get_title",
                    arguments={"timeout_ms": 1000},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(snapshot_gate.entered.wait(2))
                    asyncio.run_coroutine_threadsafe(
                        clock.advance_to(1), running.loop
                    ).result(2)
                    failed_request.settimeout(0.5)
                    try:
                        terminal = receive_message(failed_request)
                    except TimeoutError:
                        snapshot_gate.release()
                        terminal = receive_message(failed_request)
                        self.fail("capture snapshot held the request past its deadline")
                    finally:
                        snapshot_gate.release()
                    self.assertEqual("failed", terminal["status"])
                    self.assertEqual(
                        "browser_crashed",
                        terminal["error"]["code"],  # type: ignore[index]
                    )

    def test_execution_timeout_returns_before_fallback_snapshot(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock = _ManualClock()
            driver = _BlockingTitleDriver()
            snapshot_gate = driver.block_snapshot()
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: datetime(2026, 1, 1, tzinfo=UTC),
                    clock=clock,
                )
            ) as running:
                socket_path = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                failed_request = open_command_request(
                    socket_path,
                    self.credential,
                    request_id="capture-execution-timeout",
                    operation="page.get_title",
                    arguments={"timeout_ms": 1000},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(driver.title_entered.wait(2))
                    asyncio.run_coroutine_threadsafe(
                        clock.advance_to(1), running.loop
                    ).result(2)
                    self.assertTrue(snapshot_gate.entered.wait(2))
                    failed_request.settimeout(1)
                    try:
                        terminal = receive_message(failed_request)
                    except TimeoutError:
                        snapshot_gate.release()
                        receive_message(failed_request)
                        self.fail("capture snapshot held the timed-out request")
                    finally:
                        snapshot_gate.release()
                    self.assertEqual("failed", terminal["status"])
                    self.assertEqual(
                        "wait_timeout",
                        terminal["error"]["code"],  # type: ignore[index]
                    )

    def test_fallback_snapshot_keeps_browser_stop_waiting_for_driver(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FailingTitleDriver()
            snapshot_gate = driver.block_snapshot()
            driver.fail = True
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
                failed_request = open_command_request(
                    socket,
                    self.credential,
                    request_id="capture-snapshot-active",
                    operation="page.get_title",
                    arguments={},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(snapshot_gate.entered.wait(2))
                    stopping = open_command_request(
                        socket,
                        admin,
                        request_id="capture-snapshot-stop",
                        operation="admin.browser.stop",
                        arguments={},
                    )
                    with stopping:
                        self.assertEqual("accepted", receive_message(stopping)["type"])
                        status = None
                        for _attempt in range(100):
                            status = self.request(socket, admin, "admin.status")
                            if status["result"]["browser_state"] == "stopped":  # type: ignore[index]
                                break
                            threading.Event().wait(0.01)
                        self.assertIsNotNone(status)
                        self.assertEqual(
                            "stopped",
                            status["result"]["browser_state"],  # type: ignore[index]
                        )
                        stop_calls_during_snapshot = tuple(driver.stop_calls)
                        snapshot_gate.release()
                        self.assertEqual(
                            "failed", receive_message(failed_request)["status"]
                        )
                        self.assertEqual(
                            "succeeded", receive_message(stopping)["status"]
                        )
                        self.assertEqual((), stop_calls_during_snapshot)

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

    def test_artifacts_expire_at_exact_retention_boundary_while_broker_is_idle(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wall_now = [datetime(2026, 1, 1, tzinfo=UTC)]
            capture_path = root / "capture"
            elapsed = _ManualClock()
            driver = FailingTitleDriver()
            driver.fail = True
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
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: wall_now[0],
                    clock=elapsed,
                )
            ) as running:
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(5), running.loop
                ).result(2)
                wall_now[0] += timedelta(seconds=5)
                created_at = wall_now[0]
                socket_path = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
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
                    self.request(socket_path, self.credential, "page.get_title")[
                        "status"
                    ],
                )
                artifacts = list(capture_path.iterdir())
                self.assertEqual(1, len(artifacts))
                artifact = artifacts[0]

                wall_now[0] = created_at + timedelta(hours=24) - timedelta(seconds=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(24 * 60 * 60 + 4), running.loop
                ).result(2)
                self.assertTrue(artifact.exists())

                wall_now[0] = created_at + timedelta(hours=24)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(24 * 60 * 60 + 5), running.loop
                ).result(2)
                self.assert_artifact_removed(artifact)

    def test_forward_wall_clock_jump_expires_idle_artifact_at_next_check(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            created_at = datetime(2026, 1, 1, tzinfo=UTC)
            capture_path = root / "capture"
            artifact_id = CaptureStore.open(
                capture_path, wall_clock=lambda: created_at
            ).write(b"private artifact")
            wall_now = [created_at]
            elapsed = _ManualClock()
            next_check = elapsed.watch(60)
            with RunningBroker(
                self.broker(root, FakeDriver(), lambda: wall_now[0], clock=elapsed)
            ) as running:
                self.assertTrue(next_check.wait(2))
                artifact = capture_path / artifact_id
                wall_now[0] = created_at + timedelta(days=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60), running.loop
                ).result(2)
                self.assert_artifact_removed(artifact)

    def test_startup_schedules_existing_artifact_expiry(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            capture_path = root / "capture"
            created_at = datetime(2026, 1, 1, tzinfo=UTC)
            store = CaptureStore.open(capture_path, wall_clock=lambda: created_at)
            artifact_id = store.write(b"existing private artifact")
            wall_now = [created_at + timedelta(hours=23)]
            elapsed = _ManualClock()
            expiry_wait = elapsed.watch(60)

            with RunningBroker(
                self.broker(
                    root,
                    FakeDriver(),
                    lambda: wall_now[0],
                    clock=elapsed,
                )
            ) as running:
                artifact = capture_path / artifact_id
                self.assertTrue(artifact.exists())
                self.assertTrue(expiry_wait.wait(2))
                wall_now[0] = created_at + timedelta(hours=24) - timedelta(seconds=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60 * 60 - 1), running.loop
                ).result(2)
                self.assertTrue(artifact.exists())

                wall_now[0] = created_at + timedelta(hours=24)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60 * 60), running.loop
                ).result(2)
                self.assert_artifact_removed(artifact)

    def test_retention_shutdown_cancels_clock_wait(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            created_at = datetime(2026, 1, 1, tzinfo=UTC)
            capture_path = root / "capture"
            CaptureStore.open(capture_path, wall_clock=lambda: created_at).write(
                b"existing private artifact"
            )
            elapsed = _ManualClock()
            expiry_wait = elapsed.watch(60)
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: created_at,
                clock=elapsed,
            )

            with RunningBroker(broker):
                self.assertTrue(expiry_wait.wait(2))

            self.assertFalse((root / "broker.sock").exists())

    def test_retention_storage_failure_keeps_journal_healthy_and_private(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            wall_now = [datetime(2026, 1, 1, tzinfo=UTC)]
            capture_path = root / "capture"
            elapsed = _ManualClock()
            driver = FailingTitleDriver()
            driver.fail = True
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
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: wall_now[0],
                    clock=elapsed,
                )
            ) as running:
                socket_path = root / "broker.sock"
                admin = DEFAULT_ADMINISTRATOR_CREDENTIAL
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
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
                    self.request(socket_path, self.credential, "page.get_title")[
                        "status"
                    ],
                )
                artifacts = list(capture_path.iterdir())
                self.assertEqual(1, len(artifacts))
                artifact_id = artifacts[0].name
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        admin,
                        "admin.diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                capture_path.rename(root / "capture-stash")
                capture_path.symlink_to(
                    root / "capture-stash", target_is_directory=True
                )
                wall_now[0] += timedelta(hours=24)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(24 * 60 * 60), running.loop
                ).result(2)

                status = self.request(socket_path, admin, "admin.status")
                self.assertEqual(
                    "running",
                    status["result"]["broker_state"],  # type: ignore[index]
                )
                capture_status = self.request(
                    socket_path, admin, "admin.diagnostics.capture.status"
                )
                self.assertFalse(
                    capture_status["result"]["active"]  # type: ignore[index]
                )
                export = self.request(socket_path, admin, "admin.logs.export")
                self.assertNotIn("CAPTURE_SECRET", str(export))
                self.assertTrue((root / "capture-stash" / artifact_id).exists())

    def test_capture_window_uses_elapsed_time_when_wall_clock_moves_back(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            elapsed = _ManualClock()
            wall_now = [datetime(2026, 1, 1, tzinfo=UTC)]
            broker = self.broker(root, FakeDriver(), lambda: wall_now[0], clock=elapsed)
            with RunningBroker(broker) as running:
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
                            "duration_ms": 3_600_000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                wall_now[0] -= timedelta(days=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(3_600), running.loop
                ).result(2)
                status = self.request(socket, admin, "admin.diagnostics.capture.status")
                self.assertFalse(status["result"]["active"])  # type: ignore[index]

    def test_expiry_and_stop_leave_no_active_configuration(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            now = datetime(2026, 1, 1, tzinfo=UTC)
            elapsed = _ManualClock()
            driver = FailingTitleDriver()
            with RunningBroker(
                self.broker(root, driver, lambda: now, clock=elapsed)
            ) as running:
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
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(2), running.loop
                ).result(2)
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
