import asyncio
import sqlite3
import tempfile
import threading
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
from pathlib import Path

from betake.broker import Broker
from betake.capture_store import CaptureStore
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
)
from betake.journal import (
    CaptureEvent,
    CapturePhase,
    JournalEvent,
    SQLiteJournal,
    _decode,
)
from tests.broker_test_support import (
    FakeDriver,
    RunningBroker,
    error_of,
    open_command_request,
    receive_message,
    result_of,
)
from tests.hang_guard import HANG_GUARD_SECONDS, wait_until


def stored_events(journal_directory: Path) -> list[JournalEvent]:
    connection = sqlite3.connect(journal_directory / "operational-journal.sqlite3")
    connection.row_factory = sqlite3.Row
    try:
        rows = connection.execute(
            "SELECT * FROM journal_events ORDER BY sequence DESC"
        ).fetchall()
    finally:
        connection.close()
    return [_decode(row).event for row in rows]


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


class CaptureBrokerTests(unittest.TestCase):
    request_number = 0

    def request(
        self,
        socket: Path,
        operation: str,
        arguments: Mapping[str, object] | None = None,
    ) -> dict[str, object]:
        self.request_number += 1
        with open_command_request(
            socket,
            request_id=f"capture-test-{self.request_number}",
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def assert_artifact_removed(self, artifact):
        wait_until(lambda: not artifact.exists())

    def broker(self, root, driver, wall_clock, *, clock=None):
        return Broker(
            root / "broker.sock",
            driver=driver,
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
                self.assertEqual(
                    "succeeded",
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                start = self.request(
                    socket,
                    "diagnostics.capture.start",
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
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                self.assertEqual(
                    "failed",
                    self.request(socket, "page.read", {"ref": "@e999"})["status"],
                )
                self.assertTrue(
                    result_of(self.request(socket, "diagnostics.capture.status"))[
                        "active"
                    ]
                )
                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket, "page.get_title")["status"],
                )
                files = list((root / "capture").iterdir())
                self.assertEqual(1, len(files))
                self.assertEqual(0o700, (root / "capture").stat().st_mode & 0o777)
                self.assertEqual(0o600, files[0].stat().st_mode & 0o777)
                self.assertIn("CAPTURE_SECRET", files[0].read_text())
                status = self.request(socket, "diagnostics.capture.status")
                self.assertIsInstance(status["result"], dict)
                self.assertFalse(result_of(status)["active"])
                export = self.request(socket, "logs.export")
                self.assertNotIn("CAPTURE_SECRET", str(export))
            events = stored_events(root / "journal")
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
                    "diagnostics.capture.status",
                )
                self.assertFalse(result_of(status)["active"])

    def test_fallback_snapshot_cannot_outlive_execution_deadline(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock = _ManualClock()
            driver = FailingTitleDriver()
            capture_gate = driver.block_capture()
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
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                failed_request = open_command_request(
                    socket_path,
                    request_id="capture-snapshot-deadline",
                    operation="page.get_title",
                    arguments={"timeout_ms": 1000},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(capture_gate.entered.wait(HANG_GUARD_SECONDS))
                    asyncio.run_coroutine_threadsafe(
                        clock.advance_to(1), running.loop
                    ).result(HANG_GUARD_SECONDS)
                    failed_request.settimeout(HANG_GUARD_SECONDS)
                    try:
                        terminal = receive_message(failed_request)
                    except TimeoutError:
                        capture_gate.release()
                        terminal = receive_message(failed_request)
                        self.fail("capture snapshot held the request past its deadline")
                    finally:
                        capture_gate.release()
                    self.assertEqual("failed", terminal["status"])
                    self.assertEqual(
                        "browser_crashed",
                        error_of(terminal)["code"],
                    )

    def test_execution_timeout_returns_before_fallback_snapshot(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock = _ManualClock()
            driver = _BlockingTitleDriver()
            capture_gate = driver.block_capture()
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: datetime(2026, 1, 1, tzinfo=UTC),
                    clock=clock,
                )
            ) as running:
                socket_path = root / "broker.sock"
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                failed_request = open_command_request(
                    socket_path,
                    request_id="capture-execution-timeout",
                    operation="page.get_title",
                    arguments={"timeout_ms": 1000},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(driver.title_entered.wait(HANG_GUARD_SECONDS))
                    asyncio.run_coroutine_threadsafe(
                        clock.advance_to(1), running.loop
                    ).result(HANG_GUARD_SECONDS)
                    self.assertTrue(capture_gate.entered.wait(HANG_GUARD_SECONDS))
                    failed_request.settimeout(HANG_GUARD_SECONDS)
                    try:
                        terminal = receive_message(failed_request)
                    except TimeoutError:
                        capture_gate.release()
                        receive_message(failed_request)
                        self.fail("capture snapshot held the timed-out request")
                    finally:
                        capture_gate.release()
                    self.assertEqual("failed", terminal["status"])
                    self.assertEqual(
                        "wait_timeout",
                        error_of(terminal)["code"],
                    )

    def test_fallback_snapshot_keeps_browser_stop_waiting_for_driver(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            driver = FailingTitleDriver()
            capture_gate = driver.block_capture()
            driver.fail = True
            with RunningBroker(
                self.broker(root, driver, lambda: datetime(2026, 1, 1, tzinfo=UTC))
            ) as running:
                socket = root / "broker.sock"
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                failed_request = open_command_request(
                    socket,
                    request_id="capture-snapshot-active",
                    operation="page.get_title",
                    arguments={},
                )
                with failed_request:
                    self.assertEqual(
                        "accepted", receive_message(failed_request)["type"]
                    )
                    self.assertTrue(capture_gate.entered.wait(HANG_GUARD_SECONDS))
                    stopping = threading.Thread(
                        target=running.stop_browser, args=(HANG_GUARD_SECONDS,)
                    )
                    stopping.start()
                    wait_until(lambda: running.broker._browser_state.value == "stopped")
                    stop_calls_during_snapshot = tuple(driver.stop_calls)
                    capture_gate.release()
                    self.assertEqual(
                        "failed", receive_message(failed_request)["status"]
                    )
                    stopping.join(HANG_GUARD_SECONDS)
                    self.assertFalse(stopping.is_alive())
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
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        "diagnostics.capture.start",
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
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual(
                    "succeeded", self.request(socket, "logs.list")["status"]
                )
                status = self.request(socket, "diagnostics.capture.status")
                self.assertFalse(result_of(status)["active"])
            events = stored_events(root / "journal")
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
                ).result(HANG_GUARD_SECONDS)
                wall_now[0] += timedelta(seconds=5)
                created_at = wall_now[0]
                socket_path = root / "broker.sock"
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket_path, "page.get_title")["status"],
                )
                artifacts = list(capture_path.iterdir())
                self.assertEqual(1, len(artifacts))
                artifact = artifacts[0]

                wall_now[0] = created_at + timedelta(hours=24) - timedelta(seconds=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(24 * 60 * 60 + 4), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(artifact.exists())

                wall_now[0] = created_at + timedelta(hours=24)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(24 * 60 * 60 + 5), running.loop
                ).result(HANG_GUARD_SECONDS)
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
                self.assertTrue(next_check.wait(HANG_GUARD_SECONDS))
                artifact = capture_path / artifact_id
                wall_now[0] = created_at + timedelta(days=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60), running.loop
                ).result(HANG_GUARD_SECONDS)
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
                self.assertTrue(expiry_wait.wait(HANG_GUARD_SECONDS))
                wall_now[0] = created_at + timedelta(hours=24) - timedelta(seconds=1)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60 * 60 - 1), running.loop
                ).result(HANG_GUARD_SECONDS)
                self.assertTrue(artifact.exists())

                wall_now[0] = created_at + timedelta(hours=24)
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(60 * 60), running.loop
                ).result(HANG_GUARD_SECONDS)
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
                self.assertTrue(expiry_wait.wait(HANG_GUARD_SECONDS))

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
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket_path, "page.get_title")["status"],
                )
                artifacts = list(capture_path.iterdir())
                self.assertEqual(1, len(artifacts))
                artifact_id = artifacts[0].name
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket_path,
                        "diagnostics.capture.start",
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
                ).result(HANG_GUARD_SECONDS)

                self.assertEqual(
                    "succeeded", self.request(socket_path, "logs.list")["status"]
                )
                capture_status = self.request(socket_path, "diagnostics.capture.status")
                self.assertFalse(result_of(capture_status)["active"])
                export = self.request(socket_path, "logs.export")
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
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        "diagnostics.capture.start",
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
                ).result(HANG_GUARD_SECONDS)
                status = self.request(socket, "diagnostics.capture.status")
                self.assertFalse(result_of(status)["active"])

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
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 1000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                asyncio.run_coroutine_threadsafe(
                    elapsed.advance_to(2), running.loop
                ).result(HANG_GUARD_SECONDS)
                driver.fail = True
                self.assertEqual(
                    "failed",
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual([], list((root / "capture").iterdir()))
                status = self.request(socket, "diagnostics.capture.status")
                self.assertIsInstance(status["result"], dict)
                self.assertFalse(result_of(status)["active"])
                self.assertEqual(
                    "succeeded",
                    self.request(socket, "diagnostics.capture.stop")["status"],
                )
                self.assertEqual(
                    "succeeded",
                    self.request(
                        socket,
                        "diagnostics.capture.start",
                        {
                            "operation": "page.get_title",
                            "duration_ms": 60000,
                            "next_failure": True,
                        },
                    )["status"],
                )
                self.assertEqual(
                    "failed",
                    self.request(socket, "page.get_title")["status"],
                )
                self.assertEqual(1, len(list((root / "capture").iterdir())))
                purged = self.request(socket, "diagnostics.capture.purge")
                self.assertEqual(1, result_of(purged)["purged"])
                self.assertEqual([], list((root / "capture").iterdir()))
