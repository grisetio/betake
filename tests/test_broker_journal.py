from __future__ import annotations

import asyncio
import itertools
import json
import shlex
import tempfile
import time
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from uuid import UUID

from live_web._journal_failure import FailurePlan, _FailureInjectionJournal
from live_web.authority import AdministratorCredential, WorkspaceCredential
from live_web.broker import Broker
from live_web.cli import parse_command
from live_web.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    VisibleInputMarker,
)
from live_web.journal import (
    BrokerEvent,
    BrokerPhase,
    EventContext,
    EventScope,
    JournalQuery,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RetentionPolicy,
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


class _CrashOnceTitleDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.fail_next_title = False

    async def get_title(self, tab_id: str) -> str:
        if self.fail_next_title:
            self.fail_next_title = False
            raise RuntimeError("private driver failure")
        return await super().get_title(tab_id)


class _CloseEventDriver(FakeDriver):
    async def close_tab(self, tab_id: str) -> None:
        await super().close_tab(tab_id)
        if self.page_closed_handler is not None:
            self.page_closed_handler(tab_id)


class _GatedCloseEventDriver(FakeDriver):
    def __init__(self) -> None:
        super().__init__()
        self.close_gate = _DriverGate()

    async def close_tab(self, tab_id: str) -> None:
        await super().close_tab(tab_id)
        if self.page_closed_handler is not None:
            self.page_closed_handler(tab_id)
        await self.close_gate.wait()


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
        *,
        debug: bool = False,
    ) -> dict[str, object]:
        with open_command_request(
            socket_path,
            credential,
            request_id=request_id,
            operation=operation,
            arguments={} if arguments is None else arguments,
            debug=debug,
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
                for index in range(26):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"workspace-one-page-{index}",
                        "page.get_title",
                    )
                    self.request(
                        root / "broker.sock",
                        other_credential,
                        f"workspace-two-page-{index}",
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
                next_page = self.request(
                    root / "broker.sock",
                    self.credential,
                    "list-next-logs-page",
                    "logs.list",
                    {
                        "operation": "page.get_title",
                        "before_sequence": listed["result"]["next_before"],
                    },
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
        next_page_records = next_page["result"]["records"]
        self.assertEqual(100, len(records))
        self.assertTrue(next_page_records)
        sequences = [int(record["sequence"]) for record in records]
        self.assertTrue(
            any(newer - older > 1 for newer, older in itertools.pairwise(sequences))
        )
        self.assertTrue(
            all(record["workspace_id"] == "workspace-1" for record in records)
        )
        self.assertTrue(
            all(record["workspace_id"] == "workspace-1" for record in next_page_records)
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
        visible = (
            repr(records)
            + repr(next_page_records)
            + repr(exported_records)
            + repr(projections)
        )
        self.assertNotIn(
            "workspace-two-title",
            repr(records) + repr(next_page_records) + repr(exported_records),
        )
        for prohibited in (
            "secret-navigation-request-id",
            "workspace-one-title",
            "workspace-two-title",
            "workspace-two-page-0",
            "missing-request-status",
            secret_url,
            secret_title,
        ):
            self.assertNotIn(prohibited, visible)
            self.assertNotIn(prohibited.encode(), stored)

    def test_external_owned_and_unowned_closes_are_journaled(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker) as running:
                baseline = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "external-close-history-baseline",
                    "admin.logs.list",
                    {"full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in baseline)
                unowned = asyncio.run_coroutine_threadsafe(
                    driver.emit_page(None), running.loop
                ).result(2)
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed(unowned.tab_id), running.loop
                ).result(2)
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(2)
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "external-close-history",
                    "admin.logs.list",
                    {"full": True},
                )["result"]["records"]

        event_types = {
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
        }
        self.assertIn("ownership.unowned_tab_closed", event_types)
        self.assertIn("ownership.tab_closed", event_types)
        self.assertIn("ownership.tab_opened", event_types)

    def test_broker_requested_close_is_journaled_once(self) -> None:
        driver = _CloseEventDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                baseline = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "requested-close-history-baseline",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in baseline)
                closed = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "requested-close-history-close",
                    "admin.tab.close",
                    {"tab_id": "tab-1"},
                )
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "requested-close-history-after",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]

        self.assertEqual("succeeded", closed["status"])
        transitions = [
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
            and record["event_type"].startswith("ownership.tab_")
        ]
        self.assertEqual(1, transitions.count("ownership.tab_closed"))
        self.assertEqual(1, transitions.count("ownership.tab_opened"))

    def test_timed_out_requested_close_records_one_close_and_replacement(self) -> None:
        driver = _GatedCloseEventDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                baseline = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "timed-out-close-history-baseline",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in baseline)
                with open_command_request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    request_id="timed-out-close-history-close",
                    operation="admin.tab.close",
                    arguments={"tab_id": "tab-1", "timeout_ms": 1},
                ) as close_request:
                    self.assertEqual("accepted", receive_message(close_request)["type"])
                    self.assertTrue(driver.close_gate.entered.wait(2))
                    time.sleep(0.05)
                    driver.close_gate.release()
                    closed = receive_message(close_request)
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "timed-out-close-history-after",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]

        transitions = [
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", closed["error"]["code"])
        self.assertEqual(1, transitions.count("ownership.tab_closed"))
        self.assertEqual(1, transitions.count("ownership.tab_opened"))

    def test_failed_requested_close_journals_only_the_physical_close(self) -> None:
        driver = FakeDriver()
        driver.create_tab_failure_on_call = 2
        driver.recover_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                baseline = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-requested-close-history-baseline",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in baseline)
                closed = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-requested-close-history-close",
                    "admin.tab.close",
                    {"tab_id": "tab-1"},
                )
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-requested-close-history-after",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]

        transitions = [
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", closed["error"]["code"])
        self.assertEqual(["ownership.tab_closed"], transitions)

    def test_admin_close_records_last_tab_replacement(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                tabs_before = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tabs-before-close",
                    "admin.tab.list",
                )["result"]["tabs"]
                closed_tab_id = tabs_before[0]["tab_id"]
                history_before = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tab-close-baseline",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in history_before)
                closed = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-close-last-tab",
                    "admin.tab.close",
                    {"tab_id": closed_tab_id},
                )
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tab-close-history",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                tabs_after = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tabs-after-close",
                    "admin.tab.list",
                )["result"]["tabs"]

        self.assertEqual("succeeded", closed["status"])
        self.assertNotEqual(closed_tab_id, tabs_after[0]["tab_id"])
        tab_events = [
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertIn("ownership.tab_closed", tab_events)
        self.assertIn("ownership.tab_opened", tab_events)

    def test_admin_close_records_current_tab_reselection(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                opened = self.request(
                    root / "broker.sock",
                    self.credential,
                    "workspace-open-second-tab",
                    "tab.new",
                )["result"]
                opened_tab_id = opened["tab_id"]
                baseline = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tab-select-baseline",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                baseline_sequence = max(record["sequence"] for record in baseline)
                closed = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-close-current-tab",
                    "admin.tab.close",
                    {"tab_id": opened_tab_id},
                )
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tab-reselection-history",
                    "admin.logs.list",
                    {"workspace_id": "workspace-1", "full": True},
                )["result"]["records"]
                tabs_after = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-tabs-after-current-close",
                    "admin.tab.list",
                )["result"]["tabs"]

        self.assertEqual("succeeded", closed["status"])
        self.assertNotIn(opened_tab_id, [tab["tab_id"] for tab in tabs_after])
        self.assertTrue(any(tab["current"] for tab in tabs_after))
        transition_kinds = {
            record["event_type"]
            for record in history
            if record["sequence"] > baseline_sequence
        }
        self.assertIn("ownership.tab_closed", transition_kinds)
        self.assertIn("ownership.tab_selected", transition_kinds)

    def test_admin_logs_report_byte_cap_retention_totals(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            context = EventContext(
                UUID("11111111-1111-4111-8111-111111111111"),
                EventScope.system(),
            )

            def journal_factory() -> SQLiteJournal:
                journal = SQLiteJournal.open(
                    journal_directory,
                    retention=RetentionPolicy(
                        max_age=timedelta(days=30), max_bytes=350
                    ),
                )
                for _ in range(3):
                    journal.append(BrokerEvent(context, BrokerPhase.STARTED))
                return journal

            broker = self.broker(root, FakeDriver(), journal_factory)
            with RunningBroker(broker, start_browser=False):
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "byte-cap-retention-history",
                    "admin.logs.list",
                    {"full": True},
                )["result"]["records"]

        summaries = [
            record for record in history if record["event_type"] == "retention"
        ]
        self.assertTrue(summaries)
        self.assertTrue(any(record["event_count"] >= 2 for record in summaries))

    def test_debug_presentation_does_not_change_journal_records(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(root / "journal"),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "ordinary-title",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "debugged-title",
                    "page.get_title",
                    debug=True,
                )
                records = self.request(
                    root / "broker.sock",
                    self.credential,
                    "title-history",
                    "logs.list",
                    {"full": True, "operation": "page.get_title"},
                )["result"]["records"]

        traces: dict[str, set[str]] = {}
        for record in records:
            traces.setdefault(record["trace_id"], set()).add(record["event_type"])
        self.assertEqual(2, len(traces))
        self.assertEqual(
            {
                frozenset(
                    {
                        "request.accepted",
                        "request.queued",
                        "request.execution_started",
                        "request.terminal",
                    }
                )
            },
            {frozenset(event_types) for event_types in traces.values()},
        )
        self.assertNotIn("debug", repr(records))

    def test_driver_failure_is_recorded_with_sanitized_trace_diagnostics(self) -> None:
        driver = _CrashOnceTitleDriver()
        driver.fail_next_title = True
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                failed = self.request(
                    root / "broker.sock",
                    self.credential,
                    "diagnostic-failure",
                    "page.get_title",
                )
                history = self.request(
                    root / "broker.sock",
                    self.credential,
                    "diagnostic-history",
                    "logs.list",
                    {
                        "failed": True,
                        "full": True,
                        "operation": "page.get_title",
                    },
                )

        self.assertEqual("browser_crashed", failed["error"]["code"])
        records = history["result"]["records"]
        diagnostic = next(
            record for record in records if record["event_type"] == "driver.failure"
        )
        self.assertEqual("page.get_title", diagnostic["operation"])
        self.assertEqual("transport", diagnostic["diagnostic_stage"])
        self.assertEqual("engine_transport_failure", diagnostic["sanitized_cause"])
        self.assertTrue(diagnostic["trace_id"])
        self.assertNotIn("private driver failure", repr(records))

    def test_failed_browser_recovery_records_a_sanitized_diagnostic(self) -> None:
        driver = _CrashOnceTitleDriver()
        driver.fail_next_title = True
        driver.recover_failures = 1
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                driver,
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                failed = self.request(
                    root / "broker.sock",
                    self.credential,
                    "failed-recovery-trigger",
                    "page.get_title",
                    debug=True,
                )
                history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-recovery-history",
                    "admin.logs.list",
                    {"full": True, "operation": "page.get_title"},
                )["result"]["records"]
            stored = (journal_directory / "operational-journal.sqlite3").read_bytes()

        self.assertEqual("browser_crashed", failed["error"]["code"])
        self.assertEqual(
            [
                {"type": "recovery", "phase": "started"},
                {"type": "recovery", "phase": "failed"},
                {
                    "type": "diagnostic",
                    "stage": "browser_recovery",
                    "cause": "recovery_failure",
                },
            ],
            failed["debug"]["events"][-3:],
        )
        self.assertNotIn("fake browser recovery failed", repr(failed))
        recovery_failures = [
            record
            for record in history
            if record["event_type"] == "driver.failure"
            and record["diagnostic_stage"] == "browser_recovery"
        ]
        self.assertEqual(1, len(recovery_failures))
        self.assertEqual("recovery_failure", recovery_failures[0]["sanitized_cause"])
        self.assertNotIn(b"fake browser recovery failed", stored)

    def test_administrator_logs_record_retention_pruning(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            admin_path = seed_credential_file(
                root / "administrator.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            clock = [datetime(2025, 1, 1, tzinfo=UTC)]
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(
                    journal_directory,
                    clock=lambda: clock[0],
                    retention=RetentionPolicy(
                        max_age=timedelta(days=30), max_bytes=1_000_000
                    ),
                ),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "before-retention-window",
                    "page.get_title",
                )
                clock[0] += timedelta(days=31)
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "after-retention-window",
                    "page.get_title",
                )
                history = run_cli(
                    root,
                    ("admin", "logs", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                plain_history = run_cli(
                    root,
                    ("admin", "logs"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )

        self.assertEqual(0, history.returncode, history.stderr)
        self.assertEqual(0, plain_history.returncode, plain_history.stderr)
        self.assertIn("request.accepted", plain_history.stdout)
        self.assertIn("\trequest.accepted\t", plain_history.stdout)
        records = json.loads(history.stdout)["result"]["records"]
        retention = [
            record for record in records if record["event_type"] == "retention"
        ]
        self.assertTrue(retention)
        self.assertTrue(all(record["event_count"] > 0 for record in retention))
        self.assertNotIn("before-retention-window", history.stdout)

    def test_expired_log_cursor_returns_retained_page_and_sequence_metadata(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            admin_path = seed_credential_file(
                root / "administrator.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
            clock = [datetime(2025, 1, 1, tzinfo=UTC)]
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(
                    journal_directory,
                    clock=lambda: clock[0],
                    retention=RetentionPolicy(
                        max_age=timedelta(days=1), max_bytes=1_000_000
                    ),
                ),
            )
            with RunningBroker(broker, start_browser=False):
                initial = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "initial-history",
                    "admin.logs.list",
                )
                old_cursor = min(
                    record["sequence"] for record in initial["result"]["records"]
                )
                clock[0] += timedelta(days=2)
                expired = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "expired-history-cursor",
                    "admin.logs.list",
                    {"before_sequence": old_cursor},
                )
                expired_export = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "expired-history-export",
                    "admin.logs.export",
                    {"before_sequence": old_cursor},
                )
                plain = run_cli(
                    root,
                    ("admin", "logs", "--before", str(old_cursor)),
                    credential_path=admin_path,
                    administrator_tty=True,
                )

        result = expired["result"]
        exported = expired_export["result"]
        self.assertTrue(result.get("cursor_expired"))
        self.assertTrue(result["records"])
        self.assertGreater(result["retained_range"]["oldest_sequence"], old_cursor)
        self.assertEqual(
            result["retained_range"]["oldest_sequence"],
            exported["retained_range"]["oldest_sequence"],
        )
        self.assertGreaterEqual(
            exported["retained_range"]["newest_sequence"],
            result["retained_range"]["newest_sequence"],
        )
        self.assertTrue(exported.get("cursor_expired"))
        self.assertTrue(exported["content"])
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertIn("cursor_expired", plain.stdout)
        self.assertIn("oldest retained sequence", plain.stdout)
        self.assertTrue(plain.stdout)

    def test_operational_transitions_are_sanitized_and_workspace_scoped(self) -> None:
        other_credential = "f8" * 32
        login_url = "https://login.example/private"
        secret_text = "private-page-data" * 2_000
        oversized_text = "private-page-data" * 1_000_000
        driver = _CrashOnceTitleDriver()
        other_workspace_id = "workspace-2"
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
                        workspace_id=other_workspace_id,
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
            with RunningBroker(broker) as running:
                created = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "create-workspace",
                    "admin.workspace.create",
                )["result"]
                workspace_id = created["workspace_id"]
                rotated = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "rotate-workspace",
                    "admin.workspace.rotate",
                    {"workspace_id": workspace_id},
                )["result"]
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "close-workspace",
                    "admin.workspace.close",
                    {"workspace_id": workspace_id, "tabs": "close"},
                )
                opened = self.request(
                    root / "broker.sock",
                    self.credential,
                    "open-workspace-tab",
                    "tab.new",
                )["result"]
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "select-workspace-tab",
                    "tab.select",
                    {"tab_id": "tab-1"},
                )
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "close-workspace-tab",
                    "tab.close",
                    {"tab_id": opened["tab_id"]},
                )
                login_tab = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "manual-login",
                    "admin.login",
                    {"url": login_url},
                )["result"]["tab_id"]
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "claim-login-tab",
                    "admin.tab.claim",
                    {"tab_id": login_tab, "workspace_id": "workspace-1"},
                )
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "release-login-tab",
                    "admin.tab.release",
                    {"tab_id": login_tab},
                )
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "release-takeover",
                    "admin.takeover.release",
                )
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "close-login-tab",
                    "admin.tab.close",
                    {"tab_id": login_tab},
                )
                for index in range(7):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"fill-tab-limit-{index}",
                        "tab.new",
                    )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(5)
                driver.rendered_text = DriverRenderedText(
                    (DriverTextChunk(secret_text),)
                )
                truncated = self.request(
                    root / "broker.sock",
                    self.credential,
                    "truncated-read",
                    "page.read",
                )
                self.assertEqual("succeeded", truncated["status"])
                driver.rendered_text = DriverRenderedText(
                    (DriverTextChunk(oversized_text),)
                )
                oversized = self.request(
                    root / "broker.sock",
                    self.credential,
                    "oversized-read",
                    "page.read",
                    {"full": True},
                )
                self.assertEqual("output_too_large", oversized["error"]["code"])
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "stop-browser",
                    "admin.browser.stop",
                )
                driver.start_failures = 1
                start_failure = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-browser-start",
                    "admin.browser.start",
                )
                self.assertEqual("failed", start_failure["status"])
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "restart-browser",
                    "admin.browser.start",
                )
                driver.fail_next_title = True
                recovery_failure = self.request(
                    root / "broker.sock",
                    other_credential,
                    "trigger-browser-recovery",
                    "page.get_title",
                )
                self.assertEqual("browser_crashed", recovery_failure["error"]["code"])
                admin_history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "all-operational-events",
                    "admin.logs.list",
                    {"full": True},
                )["result"]["records"]
                workspace_one_history = self.request(
                    root / "broker.sock",
                    self.credential,
                    "workspace-one-events",
                    "logs.list",
                    {"full": True},
                )["result"]["records"]
                workspace_two_history = self.request(
                    root / "broker.sock",
                    other_credential,
                    "workspace-two-events",
                    "logs.list",
                    {"full": True},
                )["result"]["records"]
            stored = b"".join(path.read_bytes() for path in journal_directory.iterdir())

        event_types = {record["event_type"] for record in admin_history}
        diagnostics = [
            (record["diagnostic_stage"], record["sanitized_cause"])
            for record in admin_history
            if record["event_type"] == "driver.failure"
        ]
        self.assertIn(
            ("request_output_bounding", "output_limit_exceeded"),
            diagnostics,
            repr(diagnostics),
        )
        self.assertIn(
            ("transport", "engine_transport_failure"), diagnostics, repr(diagnostics)
        )
        self.assertTrue(
            {
                "browser.starting",
                "browser.started",
                "browser.stopping",
                "browser.stopped",
                "browser.failed",
                "browser.recovery_started",
                "browser.recovered",
                "takeover.started",
                "takeover.released",
                "ownership.workspace_created",
                "ownership.workspace_closed",
                "ownership.tab_opened",
                "ownership.tab_selected",
                "ownership.tab_closed",
                "ownership.tab_claimed",
                "ownership.tab_released",
                "ownership.unowned_tab_opened",
                "ownership.unowned_tab_closed",
                "credential.created",
                "credential.rotated",
                "credential.closed",
                "warning.popup_limit",
                "warning.output_truncated",
                "warning.output_bound",
            }
            <= event_types
        )
        browser_records = [
            record
            for record in admin_history
            if record["event_type"].startswith("browser.")
        ]
        self.assertTrue(
            all(
                isinstance(record.get("browser_generation"), int)
                and record["browser_generation"] > 0
                for record in browser_records
            )
        )
        failures = [
            record
            for record in browser_records
            if record["event_type"] == "browser.failed"
        ]
        self.assertTrue(failures)
        self.assertTrue(
            all(
                record["outcome"] == "failed"
                and record["error_code"] == "browser_crashed"
                for record in failures
            )
        )
        self.assertTrue(
            all(
                record["workspace_id"] == "workspace-1"
                for record in workspace_one_history
            )
        )
        self.assertTrue(
            all(
                record["workspace_id"] == other_workspace_id
                for record in workspace_two_history
            )
        )
        for history in (workspace_one_history, workspace_two_history):
            history_types = {record["event_type"] for record in history}
            self.assertIn("browser.started", history_types)
            self.assertIn("takeover.started", history_types)
        active_generations = {
            record["browser_generation"]
            for record in admin_history
            if record["event_type"] in {"browser.started", "browser.recovered"}
        }
        self.assertTrue(active_generations)
        opened_records = [
            record
            for record in admin_history
            if record["event_type"] == "ownership.tab_opened"
        ]
        self.assertTrue(
            all(
                record["browser_generation"] in active_generations
                for record in opened_records
            ),
            repr(opened_records),
        )
        closed_events = [
            record
            for record in admin_history
            if record["event_type"] == "ownership.tab_closed"
            and record.get("workspace_id") == "workspace-1"
        ]
        self.assertEqual(1, len(closed_events))
        close_trace = closed_events[0].get("trace_id")
        close_trace_events = [
            record
            for record in admin_history
            if record.get("trace_id") == close_trace
            and record.get("workspace_id") == "workspace-1"
            and record["event_type"].startswith("ownership.")
        ]
        self.assertEqual(
            ["ownership.tab_closed"],
            [record["event_type"] for record in close_trace_events],
        )
        recovery_trace = next(
            record["trace_id"]
            for record in workspace_two_history
            if record.get("operation") == "page.get_title"
            and record.get("outcome") == "failed"
        )
        self.assertFalse(
            any(
                record.get("trace_id") == recovery_trace
                for record in workspace_one_history
            )
        )
        visible = (
            repr(admin_history)
            + repr(workspace_one_history)
            + repr(workspace_two_history)
        )
        for prohibited in (
            self.credential,
            other_credential,
            str(created["credential"]),
            str(rotated["credential"]),
            login_url,
            login_tab,
            secret_text,
            "private driver failure",
            "fake browser recovery failed",
            "@e1",
        ):
            self.assertNotIn(prohibited, visible)
            self.assertNotIn(prohibited.encode(), stored)

    def test_administrator_logs_filter_global_history_and_export_json_lines(
        self,
    ) -> None:
        other_credential = "f7" * 32
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            admin_path = seed_credential_file(
                root / "administrator.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
            )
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
                driver=FakeDriver(),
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
                    "workspace-one-history-secret",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    other_credential,
                    "workspace-two-history-secret",
                    "page.get_title",
                )
                for index in range(60):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"workspace-one-page-{index}",
                        "page.get_title",
                    )
                    self.request(
                        root / "broker.sock",
                        other_credential,
                        f"workspace-two-page-{index}",
                        "page.get_title",
                    )
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "failed-request-status",
                    "request.status",
                    {"request_id": "not-present"},
                )
                failed_credential = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-workspace-close",
                    "admin.workspace.close",
                    {"workspace_id": "workspace-missing", "tabs": "close"},
                )
                failed_credential_history = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "failed-credential-history",
                    "admin.logs.list",
                    {
                        "failed": True,
                        "full": True,
                        "operation": "admin.workspace.close",
                    },
                )
                scoped = run_cli(
                    root,
                    (
                        "admin",
                        "logs",
                        "--workspace",
                        "workspace-1",
                        "--operation",
                        "page.get_title",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                global_history = run_cli(
                    root,
                    ("admin", "logs", "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                next_before = json.loads(global_history.stdout)["result"]["next_before"]
                next_page = run_cli(
                    root,
                    ("admin", "logs", "--before", str(next_before), "--json"),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                filtered = run_cli(
                    root,
                    (
                        "admin",
                        "logs",
                        "--workspace",
                        "workspace-1",
                        "--failed",
                        "--since",
                        "24h",
                        "--operation",
                        "request.status",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                expired = run_cli(
                    root,
                    (
                        "admin",
                        "logs",
                        "--workspace",
                        "workspace-1",
                        "--before",
                        "1",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
                bounded_export = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "bounded-admin-export",
                    "admin.logs.export",
                    {
                        "workspace_id": "workspace-1",
                        "operation": "page.get_title",
                    },
                )
                exported = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "full-admin-export",
                    "admin.logs.export",
                    {
                        "workspace_id": "workspace-1",
                        "operation": "page.get_title",
                        "full": True,
                    },
                )

        self.assertEqual(0, scoped.returncode, scoped.stderr)
        self.assertEqual(0, global_history.returncode, global_history.stderr)
        self.assertEqual(0, next_page.returncode, next_page.stderr)
        self.assertEqual(0, filtered.returncode, filtered.stderr)
        self.assertEqual(0, expired.returncode, expired.stderr)
        self.assertEqual("succeeded", bounded_export["status"])
        self.assertEqual("succeeded", exported["status"])
        self.assertEqual("not_found", failed_credential["error"]["code"])
        failed_credential_records = failed_credential_history["result"]["records"]
        self.assertTrue(
            any(
                record["event_type"] == "credential.closed"
                and record["operation"] == "admin.workspace.close"
                and record["outcome"] == "rejected"
                and record["error_code"] == "not_found"
                for record in failed_credential_records
            )
        )
        scoped_records = json.loads(scoped.stdout)["result"]["records"]
        global_result = json.loads(global_history.stdout)["result"]
        global_records = global_result["records"]
        next_records = json.loads(next_page.stdout)["result"]["records"]
        filtered_records = json.loads(filtered.stdout)["result"]["records"]
        expired_result = json.loads(expired.stdout)["result"]
        self.assertTrue(expired_result["records"])
        self.assertTrue(expired_result["cursor_expired"])
        bounded_export_result = bounded_export["result"]
        exported_content = exported["result"]["content"]
        exported_records = [json.loads(line) for line in exported_content.splitlines()]
        self.assertTrue(scoped_records)
        self.assertTrue(
            all(
                record["workspace_id"] == "workspace-1"
                and record["operation"] == "page.get_title"
                for record in scoped_records
            )
        )
        self.assertTrue(
            {record.get("workspace_id") for record in global_records}
            >= {"workspace-1", "workspace-2"}
        )
        self.assertEqual(100, len(global_records))
        self.assertTrue(next_records)
        self.assertTrue(
            all(record["sequence"] < next_before for record in next_records)
        )
        self.assertTrue(
            all(
                record["workspace_id"] == "workspace-1"
                and record["operation"] == "request.status"
                and record["outcome"] == "failed"
                for record in filtered_records
            )
        )
        self.assertIn("next_before", bounded_export_result)
        continuation = bounded_export_result["recovery"][0]
        self.assertEqual(
            "admin.logs.export", parse_command(shlex.split(continuation)[1:]).operation
        )
        self.assertIn("--workspace workspace-1", continuation)
        self.assertIn("--before", continuation)
        self.assertEqual(
            [
                record["sequence"]
                for record in sorted(
                    exported_records,
                    key=lambda record: record["sequence"],
                    reverse=True,
                )
            ],
            [record["sequence"] for record in exported_records],
        )
        self.assertTrue(
            all(record["workspace_id"] == "workspace-1" for record in exported_records)
        )
        for secret in (
            "workspace-one-history-secret",
            "workspace-two-history-secret",
            other_credential,
            DEFAULT_ADMINISTRATOR_CREDENTIAL,
        ):
            self.assertNotIn(
                secret,
                scoped.stdout
                + global_history.stdout
                + next_page.stdout
                + filtered.stdout
                + repr(bounded_export_result)
                + exported_content,
            )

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

    def test_accepted_unknown_operations_have_sanitized_journal_records(self) -> None:
        unknown_operation = "unknown.https://secret.example/private"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            factory = lambda: SQLiteJournal.open(journal_directory)
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                terminal = self.request(
                    root / "broker.sock",
                    self.credential,
                    "unknown-operation",
                    unknown_operation,
                )
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                logs = self.request(
                    root / "broker.sock",
                    self.credential,
                    "unknown-operation-logs",
                    "logs.list",
                )

            stored = b"".join(
                path.read_bytes()
                for path in journal_directory.glob("operational-journal.sqlite3*")
            )

        self.assertEqual("unsupported_operation", terminal["error"]["code"])
        request_records = [
            record
            for record in logs["result"]["records"]
            if record.get("operation") == "<unrecognized>"
        ]
        self.assertEqual(3, len(request_records))
        self.assertEqual(
            {
                "request.accepted",
                "request.queued",
                "request.terminal",
            },
            {record["event_type"] for record in request_records},
        )
        terminal_record = next(
            record
            for record in request_records
            if record["event_type"] == "request.terminal"
        )
        self.assertEqual("rejected", terminal_record["outcome"])
        self.assertEqual("unsupported_operation", terminal_record["error_code"])
        self.assertNotIn(unknown_operation, repr(logs["result"]))
        self.assertNotIn(unknown_operation.encode(), stored)

    def test_out_of_range_log_filters_do_not_trigger_browser_recovery(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(
                    root,
                    driver,
                    lambda: SQLiteJournal.open(root / "journal"),
                )
            ):
                self.request(
                    root / "broker.sock",
                    self.credential,
                    "before-large-filter",
                    "page.get_title",
                )
                since_underflow = self.request(
                    root / "broker.sock",
                    self.credential,
                    "large-since-underflow",
                    "logs.list",
                    {"since_ms": 10**15},
                )
                since_overflow = self.request(
                    root / "broker.sock",
                    self.credential,
                    "large-since-overflow",
                    "logs.list",
                    {"since_ms": 10**18},
                )
                before = self.request(
                    root / "broker.sock",
                    self.credential,
                    "large-before",
                    "logs.list",
                    {"before_sequence": 10**19},
                )
                for index in range(101):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"oversized-since-click-{index}",
                        "page.click",
                        {"ref": "@e999"},
                    )
                oversized_continuation = self.request(
                    root / "broker.sock",
                    self.credential,
                    "oversized-since-continuation",
                    "logs.list",
                    {
                        "failed": True,
                        "since_ms": 10**1_000,
                        "operation": "page.click",
                    },
                )

        self.assertEqual("succeeded", since_underflow["status"])
        self.assertTrue(since_underflow["result"]["records"])
        self.assertEqual("succeeded", since_overflow["status"])
        self.assertTrue(since_overflow["result"]["records"])
        self.assertEqual("succeeded", before["status"])
        self.assertTrue(before["result"]["records"])
        self.assertEqual("succeeded", oversized_continuation["status"])
        recovery = oversized_continuation["result"]["recovery"][0]
        command = parse_command(shlex.split(recovery)[1:])
        self.assertEqual("logs.list", command.operation)
        self.assertNotIn("--since", recovery)
        self.assertEqual([], driver.recover_calls)

    def test_filtered_log_continuation_parses_through_the_cli_registry(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with RunningBroker(
                self.broker(
                    root,
                    FakeDriver(),
                    lambda: _FailureInjectionJournal.open(FailurePlan()),
                )
            ):
                for index in range(1_001):
                    self.request(
                        root / "broker.sock",
                        self.credential,
                        f"stale-click-{index}",
                        "page.click",
                        {"ref": "@e999"},
                    )
                filters = {
                    "failed": True,
                    "since_ms": 86_400_000,
                    "operation": "page.click",
                    "full": True,
                }
                page = self.request(
                    root / "broker.sock",
                    self.credential,
                    "filtered-log-page",
                    "logs.list",
                    filters,
                )
                export = self.request(
                    root / "broker.sock",
                    self.credential,
                    "filtered-log-export",
                    "logs.export",
                    filters,
                )

        for operation, response in (
            ("logs.list", page),
            ("logs.export", export),
        ):
            result = response["result"]
            recovery = result["recovery"][0]
            command = parse_command(shlex.split(recovery)[1:])
            self.assertEqual(operation, command.operation)
            self.assertIs(command.arguments["failed"], True)
            self.assertEqual(86_400_000, command.arguments["since_ms"])
            self.assertEqual("page.click", command.arguments["operation"])
            self.assertIs(command.arguments["full"], True)
            self.assertEqual(
                result["next_before"], command.arguments["before_sequence"]
            )

    def test_cli_reads_persisted_history_after_clean_broker_restart(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            credential_path = seed_credential_file(
                root / "workspace.credential", self.credential
            )
            admin_path = seed_credential_file(
                root / "administrator.credential", DEFAULT_ADMINISTRATOR_CREDENTIAL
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
                before_admin_history = run_cli(
                    root,
                    (
                        "admin",
                        "logs",
                        "--workspace",
                        "workspace-1",
                        "--operation",
                        "page.get_title",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                after_restart = run_cli(
                    root,
                    ("logs", "--operation", "page.get_title"),
                    credential_path=credential_path,
                )
                after_admin_history = run_cli(
                    root,
                    (
                        "admin",
                        "logs",
                        "--workspace",
                        "workspace-1",
                        "--operation",
                        "page.get_title",
                        "--json",
                    ),
                    credential_path=admin_path,
                    administrator_tty=True,
                )

        self.assertEqual(0, before_restart.returncode)
        self.assertEqual(0, after_restart.returncode)
        self.assertEqual(
            0, before_admin_history.returncode, before_admin_history.stderr
        )
        self.assertEqual(0, after_admin_history.returncode, after_admin_history.stderr)
        self.assertIn("page.get_title", before_restart.stdout)
        self.assertIn("page.get_title", after_restart.stdout)
        before_admin_records = json.loads(before_admin_history.stdout)["result"][
            "records"
        ]
        after_admin_records = json.loads(after_admin_history.stdout)["result"][
            "records"
        ]
        self.assertTrue(before_admin_records)
        self.assertTrue(after_admin_records)
        self.assertEqual(
            [record["event_type"] for record in before_admin_records],
            [record["event_type"] for record in after_admin_records],
        )
        self.assertNotIn("before-restart", before_restart.stdout)
        self.assertNotIn("before-restart", after_restart.stdout)

    def test_query_failure_latches_and_enforces_the_availability_allowlist(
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
                self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "seed-filterable-journal-failure",
                    "admin.workspace.close",
                    {"workspace_id": "workspace-missing", "tabs": "close"},
                )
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
                request_status = self.request(
                    root / "broker.sock",
                    self.credential,
                    "request-status-after-query-failure",
                    "request.status",
                    {"request_id": "failed-query"},
                )
                logs = self.request(
                    root / "broker.sock",
                    self.credential,
                    "logs-after-query-failure",
                    "logs.list",
                )
                admin_filters: dict[str, object] = {
                    "failed": True,
                    "full": True,
                    "operation": "admin.workspace.close",
                }
                admin_logs = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-logs-after-query-failure",
                    "admin.logs.list",
                    admin_filters,
                )
                admin_export = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "admin-export-after-query-failure",
                    "admin.logs.export",
                    admin_filters,
                )
                shutdown = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "shutdown-after-query-failure",
                    "admin.broker.shutdown",
                )

        self.assertEqual("journal_failed", failed["error"]["code"])
        self.assertEqual("journal_failed", status["result"]["broker_state"])
        self.assertEqual("journal_failed", request_status["error"]["code"])
        self.assertEqual("succeeded", logs["status"])
        admin_records = admin_logs["result"]["records"]
        self.assertTrue(admin_records)
        self.assertTrue(
            all(
                record["operation"] == "admin.workspace.close"
                and record["outcome"] in {"failed", "rejected", "unknown"}
                for record in admin_records
            )
        )
        self.assertEqual("succeeded", admin_export["status"])
        exported_records = [
            json.loads(line) for line in admin_export["result"]["content"].splitlines()
        ]
        self.assertTrue(exported_records)
        self.assertTrue(
            all(
                record["operation"] == "admin.workspace.close"
                and record["outcome"] in {"failed", "rejected", "unknown"}
                for record in exported_records
            )
        )
        self.assertEqual("succeeded", shutdown["status"])

    def test_acceptance_journal_failure_is_a_pre_acceptance_error_frame(self) -> None:
        for failure_ordinal in (2, 3):
            with self.subTest(failure_ordinal=failure_ordinal):
                driver = FakeDriver()
                with tempfile.TemporaryDirectory() as directory:
                    root = Path(directory)
                    broker = self.broker(
                        root,
                        driver,
                        lambda failure_ordinal=failure_ordinal: (
                            _FailureInjectionJournal.open(
                                FailurePlan(append_on=frozenset({failure_ordinal}))
                            )
                        ),
                    )
                    with RunningBroker(broker, start_browser=False):
                        connection = open_command_request(
                            root / "broker.sock",
                            self.credential,
                            request_id="acceptance-journal-failure",
                            operation="page.get_title",
                            arguments={},
                        )
                        try:
                            error = receive_message(connection)
                            self.assertEqual("error", error["type"])
                            self.assertEqual("journal_failed", error["error"]["code"])
                            with self.assertRaises(RuntimeError):
                                receive_message(connection)
                        finally:
                            connection.close()
                        status = self.request(
                            root / "broker.sock",
                            DEFAULT_ADMINISTRATOR_CREDENTIAL,
                            "status-after-admission-failure",
                            "admin.status",
                        )

                self.assertEqual("journal_failed", status["result"]["broker_state"])
                self.assertEqual([], driver.get_title_calls)
                self.assertEqual([], driver.recover_calls)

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
                    FailurePlan(append_on=frozenset({20}))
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

    def test_journal_failure_wakes_workspace_work_parked_for_takeover(self) -> None:
        driver = FakeDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = self.broker(
                root,
                driver,
                lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({21}))
                ),
            )
            with RunningBroker(broker):
                takeover = self.request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    "begin-takeover",
                    "admin.takeover.begin",
                )
                parked = open_command_request(
                    root / "broker.sock",
                    self.credential,
                    request_id="parked-observation",
                    operation="page.get_title",
                    arguments={},
                )
                self.assertEqual("accepted", receive_message(parked)["type"])
                failure = open_command_request(
                    root / "broker.sock",
                    DEFAULT_ADMINISTRATOR_CREDENTIAL,
                    request_id="fail-journal-during-takeover",
                    operation="admin.status",
                    arguments={},
                )
                try:
                    failure_frame = receive_message(failure)
                    parked_terminal = receive_message(parked)
                finally:
                    failure.close()
                    parked.close()

        self.assertEqual("succeeded", takeover["status"])
        self.assertEqual("error", failure_frame["type"])
        self.assertEqual("journal_failed", failure_frame["error"]["code"])
        self.assertEqual("failed", parked_terminal["status"])
        self.assertEqual("journal_failed", parked_terminal["error"]["code"])
        self.assertEqual([], driver.get_title_calls)
        self.assertEqual([], driver.recover_calls)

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
                    FailurePlan(append_on=frozenset({18}))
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
                    FailurePlan(append_on=frozenset({18}))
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
