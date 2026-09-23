from __future__ import annotations

import asyncio
import json
import shlex
import tempfile
import unittest
from pathlib import Path

from live_web._journal_failure import FailurePlan, _FailureInjectionJournal
from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.cli import parse_command
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverSnapshotDocument,
    VisibleInputMarker,
)
from live_web.journal import (
    BrokerEvent,
    BrokerPhase,
    JournalQuery,
    QueryScope,
    RequestEvent,
    RequestPhase,
    SQLiteJournal,
)
from tests.broker_test_support import (
    DEFAULT_ADMINISTRATOR_CREDENTIAL,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    open_command_request,
    receive_message,
    run_cli,
    seed_credential_file,
)


class _BlockingTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.title_gate = _DriverGate()

    async def get_title(self, tab_id: str) -> str:
        self.get_title_calls.append(tab_id)
        await self.title_gate.wait()
        return "Finished title"


class _UncertainClickDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )

    async def click(
        self,
        tab_id: str,
        *,
        target: object,
        mark_visible_input: VisibleInputMarker,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        raise RuntimeError("driver lost the action result")


class BrokerJournalContractTests(unittest.TestCase):
    credential = "e5" * 32

    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        journal_factory,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            credentials=(
                WorkspaceCredential.create(
                    principal="researcher",
                    workspace_id="workspace-1",
                    credential=self.credential,
                ),
            ),
            driver=driver,
            administrator_credentials=(
                AdministratorCredential.create(
                    principal="test-administrator",
                    credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                ),
            ),
            journal_factory=journal_factory,
        )

    def request(
        self,
        socket_path: Path,
        credential: str,
        request_id: str,
        operation: str,
        arguments: dict[str, object] | None = None,
    ) -> dict[str, object]:
        with open_command_request(
            socket_path,
            credential,
            request_id=request_id,
            operation=operation,
            arguments={} if arguments is None else arguments,
        ) as connection:
            self.assertEqual("accepted", receive_message(connection)["type"])
            return receive_message(connection)

    def test_journal_open_failure_prevents_socket_creation(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(open_on=frozenset({1}))
                ),
            )
            with self.assertRaisesRegex(Exception, "journal open"):
                asyncio.run(broker.start())

            self.assertFalse((root / "broker.sock").exists())

    def test_request_lifecycle_and_clean_restart_are_durable_and_sanitized(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            factory = lambda: SQLiteJournal.open(journal_directory)
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                terminal = self.request(
                    root / "broker.sock",
                    self.credential,
                    "caller-secret-request-id",
                    "page.get_title",
                )
            self.assertEqual("succeeded", terminal["status"])

            journal = SQLiteJournal.open(journal_directory)
            page = journal.query(QueryScope.administrator(), JournalQuery(limit=100))
            journal.close()

        events = tuple(record.event for record in reversed(page.records))
        self.assertIsInstance(events[0], BrokerEvent)
        self.assertEqual(BrokerPhase.STARTED, events[0].phase)
        self.assertIsInstance(events[-1], BrokerEvent)
        self.assertEqual(BrokerPhase.CLEAN_STOPPED, events[-1].phase)
        title_events = tuple(
            event
            for event in events
            if isinstance(event, RequestEvent) and event.operation == "page.get_title"
        )
        self.assertEqual(
            tuple(RequestPhase), tuple(event.phase for event in title_events)
        )
        self.assertEqual(1, len({event.context.trace_id for event in title_events}))
        self.assertTrue(
            all(event.context.browser_generation == 1 for event in title_events)
        )
        self.assertNotIn("caller-secret-request-id", repr(events))

    def test_workspace_logs_filter_and_export_without_cross_workspace_data(
        self,
    ) -> None:
        other_credential = "f6" * 32
        secret_url = "https://secret.example/private-path"
        secret_title = "private response content"
        driver = FakeDriver()
        driver.title = secret_title
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                credentials=(
                    WorkspaceCredential.create(
                        principal="researcher",
                        workspace_id="workspace-1",
                        credential=self.credential,
                    ),
                    WorkspaceCredential.create(
                        principal="other",
                        workspace_id="workspace-2",
                        credential=other_credential,
                    ),
                ),
                driver=driver,
                administrator_credentials=(
                    AdministratorCredential.create(
                        principal="test-administrator",
                        credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    ),
                ),
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "secret-navigation-request-id",
                    "page.open",
                    {"url": secret_url},
                )
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "workspace-one-title",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    other_credential,
                    "workspace-two-title",
                    "page.get_title",
                )
                missing = self.request(
                    root / "broker.sock",
                    self.credential,
                    "missing-request-status",
                    "request.status",
                    {"request_id": "not-present"},
                )
                listed = self.request(
                    root / "broker.sock",
                    self.credential,
                    "list-logs",
                    "logs.list",
                    {"operation": "page.get_title"},
                )
                failed = self.request(
                    root / "broker.sock",
                    self.credential,
                    "list-failed-logs",
                    "logs.list",
                    {"failed": True, "operation": "request.status"},
                )
                exported = self.request(
                    root / "broker.sock",
                    self.credential,
                    "export-logs",
                    "logs.export",
                    {"operation": "page.get_title"},
                )
            stored = b"".join(path.read_bytes() for path in journal_directory.iterdir())
            journal = SQLiteJournal.open(journal_directory)
            projections = (
                journal.query(QueryScope.workspace("workspace-1"), JournalQuery()),
                journal.query(QueryScope.workspace("workspace-2"), JournalQuery()),
            )
            journal.close()

        self.assertEqual("not_found", missing["error"]["code"])
        records = listed["result"]["records"]
        self.assertTrue(records)
        self.assertTrue(
            all(record["workspace_id"] == "workspace-1" for record in records)
        )
        self.assertTrue(
            all(record["operation"] == "page.get_title" for record in records)
        )
        failed_records = failed["result"]["records"]
        self.assertTrue(failed_records)
        self.assertTrue(
            all(
                record["operation"] == "request.status"
                and record["outcome"] == "failed"
                and record["error_code"] == "not_found"
                for record in failed_records
            )
        )
        exported_records = tuple(
            json.loads(line) for line in exported["result"]["content"].splitlines()
        )
        self.assertTrue(exported_records)
        self.assertTrue(
            all(record["workspace_id"] == "workspace-1" for record in exported_records)
        )
        visible = repr(records) + repr(exported_records) + repr(projections)
        self.assertNotIn("workspace-two-title", repr(records) + repr(exported_records))
        for prohibited in (
            "secret-navigation-request-id",
            "workspace-one-title",
            "workspace-two-title",
            "missing-request-status",
            secret_url,
            secret_title,
        ):
            self.assertNotIn(prohibited, visible)
            self.assertNotIn(prohibited.encode(), stored)

    def test_log_pagination_and_export_stop_between_complete_records(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            with RunningBroker(
                self.broker(
                    root,
                    FakeDriver(),
                    lambda: SQLiteJournal.open(journal_directory),
                )
            ):
                for index in range(30):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"title-{index}",
                        "page.get_title",
                    )
                first = self.request(
                    root / "broker.sock",
                    self.credential,
                    "first-log-page",
                    "logs.list",
                )
                first_result = first["result"]
                next_before = first_result["next_before"]
                second = self.request(
                    root / "broker.sock",
                    self.credential,
                    "second-log-page",
                    "logs.list",
                    {"before_sequence": next_before},
                )
                exported = self.request(
                    root / "broker.sock",
                    self.credential,
                    "bounded-export",
                    "logs.export",
                )

        first_records = first_result["records"]
        second_records = second["result"]["records"]
        self.assertEqual(100, len(first_records))
        self.assertTrue(second_records)
        self.assertGreater(first_records[-1]["sequence"], second_records[0]["sequence"])
        self.assertEqual(
            set(),
            {record["sequence"] for record in first_records}
            & {record["sequence"] for record in second_records},
        )
        export_result = exported["result"]
        exported_lines = export_result["content"].splitlines()
        self.assertTrue(exported_lines)
        self.assertTrue(
            all(isinstance(json.loads(line), dict) for line in exported_lines)
        )
        recovery = export_result["recovery"][0]
        self.assertEqual(
            "logs.export", parse_command(shlex.split(recovery)[1:]).operation
        )
        self.assertIn("--before", recovery)

    def test_cli_reads_persisted_history_after_clean_broker_restart(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            journal_directory = root / "journal"
            factory = lambda: SQLiteJournal.open(journal_directory)
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "before-restart",
                    "page.get_title",
                )
                before_restart = run_cli(
                    root,
                    ("logs", "--operation", "page.get_title"),
                    credential_path=credential_path,
                )
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                after_restart = run_cli(
                    root,
                    ("logs", "--operation", "page.get_title"),
                    credential_path=credential_path,
                )

        self.assertEqual(0, before_restart.returncode)
        self.assertEqual(0, after_restart.returncode)
        self.assertIn("page.get_title", before_restart.stdout)
        self.assertIn("page.get_title", after_restart.stdout)
        self.assertNotIn("before-restart", before_restart.stdout)
        self.assertNotIn("before-restart", after_restart.stdout)

    def test_query_failure_latches_but_status_logs_and_shutdown_remain_available(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(query_on=frozenset({1}))
                ),
            )
            with RunningBroker(broker, start_browser=False):
                failed = self.request(
                    root / "broker.sock",
                    self.credential,
                    "failed-query",
                    "logs.list",
                )
                status = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "status-after-query-failure",
                    "admin.status",
                )
                logs = self.request(
                    root / "broker.sock",
                    self.credential,
                    "logs-after-query-failure",
                    "logs.list",
                )
                shutdown = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "shutdown-after-query-failure",
                    "admin.broker.shutdown",
                )

        self.assertEqual("journal_failed", failed["error"]["code"])
        self.assertEqual("journal_failed", status["result"]["broker_state"])
        self.assertEqual("succeeded", logs["status"])
        self.assertEqual("succeeded", shutdown["status"])

    def test_journal_failure_before_execution_latches_and_prevents_driver_work(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                driver,
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({4}))
                ),
            )
            with RunningBroker(broker, start_browser=False):
                failed = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "start-browser",
                    "admin.browser.start",
                )
                status = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "status",
                    "admin.status",
                )
                authority_change = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "create-after-journal-failure",
                    "admin.workspace.create",
                )

        self.assertEqual("journal_failed", failed["error"]["code"])
        self.assertEqual([], driver.start_calls)
        self.assertEqual("journal_failed", status["result"]["broker_state"])
        self.assertEqual("journal_failed", authority_change["error"]["code"])
        self.assertEqual([], driver.recover_calls)

    def test_concurrent_active_and_queued_work_drains_without_replay_or_deadlock(
        self,
    ) -> None:
        other_credential = "a7" * 32
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = Broker(
                root / "broker.sock",
                credentials=(
                    WorkspaceCredential.create(
                        principal="researcher",
                        workspace_id="workspace-1",
                        credential=self.credential,
                    ),
                    WorkspaceCredential.create(
                        principal="other",
                        workspace_id="workspace-2",
                        credential=other_credential,
                    ),
                ),
                driver=driver,
                administrator_credentials=(
                    AdministratorCredential.create(
                        principal="test-administrator",
                        credential=DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    ),
                ),
                journal_factory=lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({12}))
                ),
            )
            with RunningBroker(broker):
                active = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="active-observation",
                    operation="page.get_title",
                    arguments={},
                )
                self.assertEqual("accepted", receive_message(active)["type"])
                self.assertTrue(driver.title_gate.entered.wait(2))

                concurrent = self.request(
                    root / "broker.sock",
                    other_credential,
                    "trigger-failure",
                    "page.get_url",
                )
                queued = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="queued-observation",
                    operation="page.get_title",
                    arguments={},
                )
                driver.title_gate.release()
                active_terminal = receive_message(active)
                active.close()
                self.assertEqual("accepted", receive_message(queued)["type"])
                queued_terminal = receive_message(queued)
                queued.close()

        self.assertEqual("succeeded", concurrent["status"])
        self.assertEqual("succeeded", active_terminal["status"])
        self.assertEqual("journal_failed", queued_terminal["error"]["code"])
        self.assertEqual(["tab-1"], driver.get_title_calls)
        self.assertEqual([], driver.recover_calls)
        self.assertGreaterEqual(len(driver.stop_calls), 1)

    def test_journal_failure_during_lifecycle_completion_closes_started_browser(
        self,
    ) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                driver,
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({5}))
                ),
            )
            with RunningBroker(broker, start_browser=False):
                started = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "start-with-terminal-failure",
                    "admin.browser.start",
                )
                status = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "status-after-start-failure",
                    "admin.status",
                )

        self.assertEqual("succeeded", started["status"])
        self.assertEqual("journal_failed", status["result"]["broker_state"])
        self.assertEqual([None], driver.start_calls)
        self.assertGreaterEqual(len(driver.stop_calls), 1)

    def test_terminal_journal_failure_after_visible_input_keeps_unknown_outcome_without_recovery(
        self,
    ) -> None:
        driver = _UncertainClickDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                driver,
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({13}))
                ),
            )
            with RunningBroker(broker):
                snapshot = self.request(
                    root / "broker.sock",
                    self.credential,
                    "snapshot",
                    "page.snapshot",
                )
                terminal = self.request(
                    root / "broker.sock",
                    self.credential,
                    "uncertain-click",
                    "page.click",
                    {"ref": "@e1"},
                )

        self.assertEqual("succeeded", snapshot["status"])
        self.assertEqual("unknown_outcome", terminal["error"]["code"])
        self.assertEqual(1, len(driver.action_calls))
        self.assertEqual([], driver.recover_calls)
        self.assertGreaterEqual(len(driver.stop_calls), 1)

    def test_terminal_journal_failure_preserves_known_action_outcome_and_closes_browser(
        self,
    ) -> None:
        driver = FakeDriver()
        driver.page_snapshot = DriverPageSnapshot(
            url="https://example.test/form",
            document=DriverSnapshotDocument(
                (
                    DriverAccessibilityNode(
                        "button", "Save", target=object(), interactive=True
                    ),
                )
            ),
        )
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                driver,
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({13}))
                ),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "snapshot-before-click",
                    "page.snapshot",
                )
                terminal = self.request(
                    root / "broker.sock",
                    self.credential,
                    "known-click",
                    "page.click",
                    {"ref": "@e1"},
                )
                rejected = self.request(
                    root / "broker.sock",
                    self.credential,
                    "after-failure",
                    "page.get_title",
                )

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual("journal_failed", rejected["error"]["code"])
        self.assertEqual(1, len(driver.action_calls))
        self.assertGreaterEqual(len(driver.stop_calls), 1)
        self.assertEqual([], driver.recover_calls)


if __name__ == "__main__":
    unittest.main()
