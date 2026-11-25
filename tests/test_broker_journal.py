from __future__ import annotations

import asyncio
import itertools
import json
import shlex
import sqlite3
import tempfile
import time
import unittest
from collections.abc import Mapping
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import cast
from uuid import UUID

from betake._journal_failure import FailurePlan, _FailureInjectionJournal
from betake.broker import Broker
from betake.cli import parse_command
from betake.driver import (
    DriverAccessibilityNode,
    DriverPageSnapshot,
    DriverPoint,
    DriverRenderedText,
    DriverSnapshotDocument,
    DriverTextChunk,
    VisibleInputMarker,
)
from betake.journal import (
    BrokerEvent,
    BrokerPhase,
    BrowserEvent,
    BrowserPhase,
    CommittedEvent,
    EventContext,
    EventScope,
    JournalQuery,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RetentionEvent,
    RetentionPolicy,
    SQLiteJournal,
    _decode,
)
from tests.broker_test_support import (
    DEFAULT_WORKSPACE_ID,
    FIRST_RESTART_ONLY,
    FakeDriver,
    RunningBroker,
    _DriverGate,
    error_of,
    open_command_request,
    open_initial_tab,
    receive_message,
    result_of,
    run_cli,
    workspace_id_for,
)
from tests.hang_guard import HANG_GUARD_SECONDS, wait_until
from tests.test_browser_supervision import _ManualClock


def _records(message: Mapping[str, object]) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", result_of(message)["records"])


def stored_events(journal_directory: Path) -> tuple[CommittedEvent, ...]:
    connection = sqlite3.connect(journal_directory / "operational-journal.sqlite3")
    connection.row_factory = sqlite3.Row
    try:
        rows = connection.execute(
            "SELECT * FROM journal_events ORDER BY sequence DESC"
        ).fetchall()
    finally:
        connection.close()
    return tuple(_decode(row) for row in rows)


def _tabs(message: Mapping[str, object]) -> list[dict[str, object]]:
    return cast("list[dict[str, object]]", result_of(message)["tabs"])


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
            self.crash()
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
        point: DriverPoint | None = None,
    ) -> None:
        mark_visible_input()
        self.action_calls.append(("click", tab_id, target))
        raise RuntimeError("driver lost the action result")


class BrokerJournalContractTests(unittest.TestCase):
    def broker(
        self,
        root: Path,
        driver: FakeDriver,
        journal_factory,
    ) -> Broker:
        return Broker(
            root / "broker.sock",
            driver=driver,
            journal_factory=journal_factory,
            supervision=FIRST_RESTART_ONLY,
        )

    def request(
        self,
        socket_path: Path,
        request_id: str,
        operation: str,
        arguments: dict[str, object] | None = None,
        *,
        session: str | None = None,
        debug: bool = False,
    ) -> dict[str, object]:
        with open_command_request(
            socket_path,
            session=session,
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
                    "caller-secret-request-id",
                    "page.get_title",
                )
            self.assertEqual("succeeded", terminal["status"])

            stored = stored_events(journal_directory)

        events = tuple(record.event for record in reversed(stored))
        self.assertIsInstance(events[0], BrokerEvent)
        self.assertEqual(BrokerPhase.STARTED, cast("BrokerEvent", events[0]).phase)
        self.assertIsInstance(events[-1], BrokerEvent)
        self.assertEqual(
            BrokerPhase.CLEAN_STOPPED, cast("BrokerEvent", events[-1]).phase
        )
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

    def test_every_request_records_how_long_it_queued_and_ran(self) -> None:
        self.maxDiff = None
        held_seconds = 3.0
        driver = _BlockingTitleDriver()
        clock = _ManualClock()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
                clock=clock,
            )
            with RunningBroker(broker) as running:
                active = open_command_request(
                    root / "broker.sock",
                    request_id="active-title",
                    operation="page.get_title",
                    arguments={},
                )
                self.assertEqual("accepted", receive_message(active)["type"])
                self.assertTrue(driver.title_gate.entered.wait(HANG_GUARD_SECONDS))
                queued = open_command_request(
                    root / "broker.sock",
                    request_id="queued-url",
                    operation="page.get_url",
                    arguments={},
                )
                wait_until(
                    lambda: any(
                        isinstance(record.event, RequestEvent)
                        and record.event.operation == "page.get_url"
                        for record in stored_events(journal_directory)
                    )
                )
                asyncio.run_coroutine_threadsafe(
                    clock.advance_to(held_seconds), running.loop
                ).result(HANG_GUARD_SECONDS)
                driver.title_gate.release()
                self.assertEqual("succeeded", receive_message(active)["status"])
                self.assertEqual("accepted", receive_message(queued)["type"])
                self.assertEqual("succeeded", receive_message(queued)["status"])
                active.close()
                queued.close()
            stored = stored_events(journal_directory)

        held_us = int(held_seconds * 1_000_000)
        timings = {
            (event.operation, event.phase): (
                event.queue_duration_us,
                event.execution_duration_us,
            )
            for event in (record.event for record in stored)
            if isinstance(event, RequestEvent)
            and event.phase in {RequestPhase.EXECUTION_STARTED, RequestPhase.TERMINAL}
        }
        self.assertEqual(
            {
                ("page.get_title", RequestPhase.EXECUTION_STARTED): (0, None),
                ("page.get_title", RequestPhase.TERMINAL): (0, held_us),
                ("page.get_url", RequestPhase.EXECUTION_STARTED): (held_us, None),
                ("page.get_url", RequestPhase.TERMINAL): (held_us, 0),
            },
            timings,
        )

    def test_workspace_logs_filter_and_export_without_cross_workspace_data(
        self,
    ) -> None:
        other_session = "f6" * 32
        secret_url = "https://secret.example/private-path"
        secret_title = "private response content"
        driver = FakeDriver()
        driver.title = secret_title
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    "secret-navigation-request-id",
                    "page.open",
                    {"url": secret_url},
                )
                self.request(
                    root / "broker.sock",
                    "workspace-one-title",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    "workspace-two-title",
                    "page.get_title",
                    session=other_session,
                )
                for index in range(26):
                    self.request(
                        root / "broker.sock",
                        f"workspace-one-page-{index}",
                        "page.get_title",
                    )
                    self.request(
                        root / "broker.sock",
                        f"workspace-two-page-{index}",
                        "page.get_title",
                        session=other_session,
                    )
                missing = self.request(
                    root / "broker.sock",
                    "missing-request-status",
                    "request.status",
                    {"request_id": "not-present"},
                )
                listed = self.request(
                    root / "broker.sock",
                    "list-logs",
                    "logs.list",
                    {"operation": "page.get_title"},
                )
                next_page = self.request(
                    root / "broker.sock",
                    "list-next-logs-page",
                    "logs.list",
                    {
                        "operation": "page.get_title",
                        "before_sequence": result_of(listed)["next_before"],
                    },
                )
                failed = self.request(
                    root / "broker.sock",
                    "list-failed-logs",
                    "logs.list",
                    {"failed": True, "operation": "request.status"},
                )
                exported = self.request(
                    root / "broker.sock",
                    "export-logs",
                    "logs.export",
                    {"operation": "page.get_title"},
                )
            stored = b"".join(path.read_bytes() for path in journal_directory.iterdir())
            journal = SQLiteJournal.open(journal_directory)
            projections = (
                journal.query(
                    QueryScope.workspace(DEFAULT_WORKSPACE_ID), JournalQuery()
                ),
                journal.query(QueryScope.workspace("workspace-2"), JournalQuery()),
            )
            journal.close()

        self.assertEqual("not_found", error_of(missing)["code"])
        records = _records(listed)
        next_page_records = _records(next_page)
        self.assertEqual(100, len(records))
        self.assertTrue(next_page_records)
        sequences = [int(cast("int", record["sequence"])) for record in records]
        self.assertTrue(
            any(newer - older > 1 for newer, older in itertools.pairwise(sequences))
        )
        self.assertTrue(
            all(record["session_id"] == DEFAULT_WORKSPACE_ID for record in records)
        )
        self.assertTrue(
            all(
                record["session_id"] == DEFAULT_WORKSPACE_ID
                for record in next_page_records
            )
        )
        self.assertTrue(
            all(record["operation"] == "page.get_title" for record in records)
        )
        failed_records = _records(failed)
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
            json.loads(line)
            for line in cast("str", result_of(exported)["content"]).splitlines()
        )
        self.assertTrue(exported_records)
        self.assertTrue(
            all(
                record["session_id"] == DEFAULT_WORKSPACE_ID
                for record in exported_records
            )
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

    def test_external_close_is_journaled_and_openerless_pages_are_closed(self) -> None:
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
                open_initial_tab(root / "broker.sock")
                baseline = _records(
                    self.request(
                        root / "broker.sock",
                        "external-close-history-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in baseline
                )
                openerless = asyncio.run_coroutine_threadsafe(
                    driver.emit_page(None), running.loop
                ).result(HANG_GUARD_SECONDS)
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page_closed("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                deadline = time.monotonic() + HANG_GUARD_SECONDS
                while True:
                    history = _records(
                        self.request(
                            root / "broker.sock",
                            f"external-close-history-{time.monotonic_ns()}",
                            "logs.list",
                            {"full": True},
                        )
                    )
                    event_types = {
                        record["event_type"]
                        for record in history
                        if cast("int", record["sequence"]) > baseline_sequence
                    }
                    if (
                        "ownership.tab_closed" in event_types
                        or time.monotonic() > deadline
                    ):
                        break
                    time.sleep(0.01)

        self.assertIn(openerless.tab_id, driver.closed_tabs)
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
                open_initial_tab(root / "broker.sock")
                baseline = _records(
                    self.request(
                        root / "broker.sock",
                        "requested-close-history-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in baseline
                )
                closed = self.request(
                    root / "broker.sock",
                    "requested-close-history-close",
                    "tab.close",
                    {"tab_id": "tab-1"},
                )
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "requested-close-history-after",
                        "logs.list",
                        {"full": True},
                    )
                )

        self.assertEqual("succeeded", closed["status"])
        transitions = [
            record["event_type"]
            for record in history
            if cast("int", record["sequence"]) > baseline_sequence
            and cast("str", record["event_type"]).startswith("ownership.tab_")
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
                open_initial_tab(root / "broker.sock")
                baseline = _records(
                    self.request(
                        root / "broker.sock",
                        "timed-out-close-history-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in baseline
                )
                with open_command_request(
                    root / "broker.sock",
                    request_id="timed-out-close-history-close",
                    operation="tab.close",
                    arguments={"tab_id": "tab-1", "timeout_ms": 1},
                ) as close_request:
                    self.assertEqual("accepted", receive_message(close_request)["type"])
                    self.assertTrue(driver.close_gate.entered.wait(HANG_GUARD_SECONDS))
                    time.sleep(0.05)
                    driver.close_gate.release()
                    closed = receive_message(close_request)
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "timed-out-close-history-after",
                        "logs.list",
                        {"full": True},
                    )
                )

        transitions = [
            record["event_type"]
            for record in history
            if cast("int", record["sequence"]) > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", error_of(closed)["code"])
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
                open_initial_tab(root / "broker.sock")
                baseline = _records(
                    self.request(
                        root / "broker.sock",
                        "failed-requested-close-history-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in baseline
                )
                closed = self.request(
                    root / "broker.sock",
                    "failed-requested-close-history-close",
                    "tab.close",
                    {"tab_id": "tab-1"},
                )
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "failed-requested-close-history-after",
                        "logs.list",
                        {"full": True},
                    )
                )

        transitions = [
            record["event_type"]
            for record in history
            if cast("int", record["sequence"]) > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertEqual("failed", closed["status"])
        self.assertEqual("unknown_outcome", error_of(closed)["code"])
        self.assertEqual(["ownership.tab_closed"], transitions)

    def test_tab_close_records_last_tab_replacement(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                open_initial_tab(root / "broker.sock")
                tabs_before = _tabs(
                    self.request(
                        root / "broker.sock",
                        "tabs-before-close",
                        "tab.list",
                    )
                )
                closed_tab_id = tabs_before[0]["tab_id"]
                history_before = _records(
                    self.request(
                        root / "broker.sock",
                        "tab-close-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in history_before
                )
                closed = self.request(
                    root / "broker.sock",
                    "close-last-tab",
                    "tab.close",
                    {"tab_id": closed_tab_id},
                )
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "tab-close-history",
                        "logs.list",
                        {"full": True},
                    )
                )
                tabs_after = _tabs(
                    self.request(
                        root / "broker.sock",
                        "tabs-after-close",
                        "tab.list",
                    )
                )

        self.assertEqual("succeeded", closed["status"])
        self.assertNotEqual(closed_tab_id, tabs_after[0]["tab_id"])
        tab_events = [
            record["event_type"]
            for record in history
            if cast("int", record["sequence"]) > baseline_sequence
            and record["event_type"] in {"ownership.tab_closed", "ownership.tab_opened"}
        ]
        self.assertIn("ownership.tab_closed", tab_events)
        self.assertIn("ownership.tab_opened", tab_events)

    def test_tab_close_records_current_tab_reselection(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                open_initial_tab(root / "broker.sock")
                opened = result_of(
                    self.request(
                        root / "broker.sock",
                        "workspace-open-second-tab",
                        "tab.new",
                    )
                )
                opened_tab_id = cast("str", opened["tab_id"])
                baseline = _records(
                    self.request(
                        root / "broker.sock",
                        "tab-select-baseline",
                        "logs.list",
                        {"full": True},
                    )
                )
                baseline_sequence = max(
                    cast("int", record["sequence"]) for record in baseline
                )
                closed = self.request(
                    root / "broker.sock",
                    "close-current-tab",
                    "tab.close",
                    {"tab_id": opened_tab_id},
                )
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "tab-reselection-history",
                        "logs.list",
                        {"full": True},
                    )
                )
                tabs_after = _tabs(
                    self.request(
                        root / "broker.sock",
                        "tabs-after-current-close",
                        "tab.list",
                    )
                )

        self.assertEqual("succeeded", closed["status"])
        self.assertNotIn(opened_tab_id, [tab["tab_id"] for tab in tabs_after])
        self.assertTrue(any(tab["current"] for tab in tabs_after))
        transition_kinds = {
            record["event_type"]
            for record in history
            if cast("int", record["sequence"]) > baseline_sequence
        }
        self.assertIn("ownership.tab_closed", transition_kinds)
        self.assertIn("ownership.tab_selected", transition_kinds)

    def test_byte_cap_pruning_is_summarized_with_retention_totals(self) -> None:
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
                self.request(
                    root / "broker.sock",
                    "byte-cap-retention-history",
                    "logs.list",
                    {"full": True},
                )
            recorded = stored_events(journal_directory)

        summaries = [
            record.event
            for record in recorded
            if isinstance(record.event, RetentionEvent)
        ]
        self.assertTrue(summaries)
        self.assertTrue(any(event.pruned_records >= 2 for event in summaries))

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
                    "ordinary-title",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    "debugged-title",
                    "page.get_title",
                    debug=True,
                )
                records = _records(
                    self.request(
                        root / "broker.sock",
                        "title-history",
                        "logs.list",
                        {"full": True, "operation": "page.get_title"},
                    )
                )

        traces: dict[str, set[str]] = {}
        for record in records:
            traces.setdefault(cast("str", record["trace_id"]), set()).add(
                cast("str", record["event_type"])
            )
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
                    "diagnostic-failure",
                    "page.get_title",
                )
                history = self.request(
                    root / "broker.sock",
                    "diagnostic-history",
                    "logs.list",
                    {
                        "failed": True,
                        "full": True,
                        "operation": "page.get_title",
                    },
                )

        self.assertEqual("browser_crashed", error_of(failed)["code"])
        records = _records(history)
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
                    "failed-recovery-trigger",
                    "page.get_title",
                    debug=True,
                )
                history = _records(
                    self.request(
                        root / "broker.sock",
                        "failed-recovery-history",
                        "logs.list",
                        {"full": True, "operation": "page.get_title"},
                    )
                )
            stored = (journal_directory / "operational-journal.sqlite3").read_bytes()

        self.assertEqual("browser_crashed", error_of(failed)["code"])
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
            cast("list[object]", cast("dict[str, object]", failed["debug"])["events"])[
                -3:
            ],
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

    def test_logs_omit_pruned_records_and_the_journal_records_the_pruning(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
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
                    "before-retention-window",
                    "page.get_title",
                )
                clock[0] += timedelta(days=31)
                self.request(
                    root / "broker.sock",
                    "after-retention-window",
                    "page.get_title",
                )
                history = run_cli(root, ("logs", "--json"))
                plain_history = run_cli(root, ("logs",))
            recorded = stored_events(journal_directory)

        self.assertEqual(0, history.returncode, history.stderr)
        self.assertEqual(0, plain_history.returncode, plain_history.stderr)
        self.assertIn("request.accepted", plain_history.stdout)
        self.assertIn("\trequest.accepted\t", plain_history.stdout)
        retention = [
            record.event
            for record in recorded
            if isinstance(record.event, RetentionEvent)
        ]
        self.assertTrue(retention)
        self.assertTrue(all(event.pruned_records > 0 for event in retention))
        self.assertNotIn("before-retention-window", history.stdout)

    def test_expired_log_cursor_returns_retained_page_and_sequence_metadata(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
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
                    "initial-history",
                    "logs.list",
                )
                old_cursor = min(
                    cast("int", record["sequence"]) for record in _records(initial)
                )
                clock[0] += timedelta(days=2)
                expired = self.request(
                    root / "broker.sock",
                    "expired-history-cursor",
                    "logs.list",
                    {"before_sequence": old_cursor},
                )
                expired_export = self.request(
                    root / "broker.sock",
                    "expired-history-export",
                    "logs.export",
                    {"before_sequence": old_cursor},
                )
                plain = run_cli(root, ("logs", "--before", str(old_cursor)))

        result = result_of(expired)
        exported = result_of(expired_export)
        self.assertTrue(result.get("cursor_expired"))
        self.assertTrue(result["records"])
        self.assertGreater(
            cast("dict[str, int]", result["retained_range"])["oldest_sequence"],
            old_cursor,
        )
        self.assertEqual(
            cast("dict[str, int]", result["retained_range"])["oldest_sequence"],
            cast("dict[str, int]", exported["retained_range"])["oldest_sequence"],
        )
        self.assertGreaterEqual(
            cast("dict[str, int]", exported["retained_range"])["newest_sequence"],
            cast("dict[str, int]", result["retained_range"])["newest_sequence"],
        )
        self.assertTrue(exported.get("cursor_expired"))
        self.assertTrue(exported["content"])
        self.assertEqual(0, plain.returncode, plain.stderr)
        self.assertIn("cursor_expired", plain.stderr)
        self.assertIn("oldest retained sequence", plain.stderr)
        self.assertTrue(plain.stdout)

    def test_log_list_says_older_records_were_pruned_only_after_pruning(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock = [datetime(2025, 1, 1, tzinfo=UTC)]
            broker = self.broker(
                root,
                FakeDriver(),
                lambda: SQLiteJournal.open(
                    root / "journal",
                    clock=lambda: clock[0],
                    retention=RetentionPolicy(
                        max_age=timedelta(days=1), max_bytes=1_000_000
                    ),
                ),
            )
            with RunningBroker(broker, start_browser=False):
                whole = self.request(root / "broker.sock", "whole-log", "logs.list")
                whole_plain = run_cli(root, ("logs",))
                clock[0] += timedelta(days=2)
                pruned = self.request(root / "broker.sock", "pruned-log", "logs.list")
                pruned_plain = run_cli(root, ("logs",))

        self.assertNotIn("pruned", result_of(whole))
        self.assertNotIn("pruned", whole_plain.stderr)
        self.assertIs(True, result_of(pruned)["pruned"])
        self.assertEqual(0, pruned_plain.returncode, pruned_plain.stderr)
        self.assertIn("older records were pruned\n", pruned_plain.stderr)

    def test_operational_transitions_are_sanitized_and_session_scoped(self) -> None:
        other_session = "private-second-session-name"
        secret_text = "private-page-data" * 2_000
        oversized_text = "private-page-data" * 1_000_000
        driver = _CrashOnceTitleDriver()
        other_session_id = workspace_id_for(other_session)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker) as running:
                self.request(
                    root / "broker.sock",
                    "open-session-tab",
                    "tab.list",
                )
                self.request(
                    root / "broker.sock",
                    "open-other-session-tab",
                    "tab.list",
                    session=other_session,
                )
                opened = result_of(
                    self.request(
                        root / "broker.sock",
                        "open-workspace-tab",
                        "tab.new",
                    )
                )
                self.request(
                    root / "broker.sock",
                    "select-workspace-tab",
                    "tab.select",
                    {"tab_id": "tab-1"},
                )
                self.request(
                    root / "broker.sock",
                    "close-workspace-tab",
                    "tab.close",
                    {"tab_id": opened["tab_id"]},
                )
                for index in range(7):
                    self.request(
                        root / "broker.sock",
                        f"fill-tab-limit-{index}",
                        "tab.new",
                    )
                asyncio.run_coroutine_threadsafe(
                    driver.emit_page("tab-1"), running.loop
                ).result(HANG_GUARD_SECONDS)
                driver.rendered_text = DriverRenderedText(
                    (DriverTextChunk(secret_text),)
                )
                truncated = self.request(
                    root / "broker.sock",
                    "truncated-read",
                    "page.read",
                )
                self.assertEqual("succeeded", truncated["status"])
                driver.rendered_text = DriverRenderedText(
                    (DriverTextChunk(oversized_text),)
                )
                oversized = self.request(
                    root / "broker.sock",
                    "oversized-read",
                    "page.read",
                    {"full": True},
                )
                self.assertEqual("output_too_large", error_of(oversized)["code"])
                running.stop_browser()
                driver.start_failures = 1
                with self.assertRaises(Exception):  # noqa: B017
                    running.launch_browser()
                running.launch_browser()
                driver.fail_next_title = True
                recovery_failure = self.request(
                    root / "broker.sock",
                    "trigger-browser-recovery",
                    "page.get_title",
                    session=other_session,
                )
                self.assertEqual("browser_crashed", error_of(recovery_failure)["code"])
                first_history = _records(
                    self.request(
                        root / "broker.sock",
                        "first-session-events",
                        "logs.list",
                        {"full": True},
                    )
                )
                second_history = _records(
                    self.request(
                        root / "broker.sock",
                        "second-session-events",
                        "logs.list",
                        {"full": True},
                        session=other_session,
                    )
                )
                combined_history = first_history + second_history
            stored = b"".join(path.read_bytes() for path in journal_directory.iterdir())
            recorded = stored_events(journal_directory)

        event_types = {record["event_type"] for record in combined_history}
        diagnostics = [
            (record["diagnostic_stage"], record["sanitized_cause"])
            for record in combined_history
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
                "ownership.tab_opened",
                "ownership.tab_selected",
                "ownership.tab_closed",
                "warning.popup_limit",
                "warning.output_truncated",
                "warning.output_bound",
            }
            <= event_types
        )
        browser_records = [
            record
            for record in combined_history
            if cast("str", record["event_type"]).startswith("browser.")
        ]
        self.assertTrue(
            all(
                isinstance(record.get("browser_generation"), int)
                and cast("int", record["browser_generation"]) > 0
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
                record["session_id"] == DEFAULT_WORKSPACE_ID for record in first_history
            )
        )
        self.assertTrue(
            all(record["session_id"] == other_session_id for record in second_history)
        )
        for history in (first_history, second_history):
            history_types = {record["event_type"] for record in history}
            self.assertIn("browser.started", history_types)
        active_generations = {
            record.event.context.browser_generation
            for record in recorded
            if isinstance(record.event, BrowserEvent)
            and record.event.phase in {BrowserPhase.STARTED, BrowserPhase.RECOVERED}
        }
        self.assertTrue(active_generations)
        opened_records = [
            record
            for record in combined_history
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
            for record in combined_history
            if record["event_type"] == "ownership.tab_closed"
            and record.get("session_id") == DEFAULT_WORKSPACE_ID
        ]
        self.assertEqual(1, len(closed_events))
        close_trace = closed_events[0].get("trace_id")
        close_trace_events = [
            record
            for record in combined_history
            if record.get("trace_id") == close_trace
            and record.get("session_id") == DEFAULT_WORKSPACE_ID
            and cast("str", record["event_type"]).startswith("ownership.")
        ]
        self.assertEqual(
            ["ownership.tab_closed"],
            [record["event_type"] for record in close_trace_events],
        )
        recovery_trace = next(
            record["trace_id"]
            for record in second_history
            if record.get("operation") == "page.get_title"
            and record.get("outcome") == "failed"
        )
        self.assertFalse(
            any(record.get("trace_id") == recovery_trace for record in first_history)
        )
        visible = repr(combined_history) + repr(first_history) + repr(second_history)
        for prohibited in (
            other_session,
            secret_text,
            "private driver failure",
            "fake browser recovery failed",
            "@e1",
        ):
            self.assertNotIn(prohibited, visible)
            self.assertNotIn(prohibited.encode(), stored)

    def test_logs_filter_page_and_export_json_lines_for_one_session(self) -> None:
        other_session = "private-second-session-name"
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            broker = Broker(
                root / "broker.sock",
                driver=FakeDriver(),
                journal_factory=lambda: SQLiteJournal.open(journal_directory),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    "workspace-one-history-secret",
                    "page.get_title",
                )
                self.request(
                    root / "broker.sock",
                    "workspace-two-history-secret",
                    "page.get_title",
                    session=other_session,
                )
                for index in range(60):
                    self.request(
                        root / "broker.sock",
                        f"workspace-one-page-{index}",
                        "page.get_title",
                    )
                    self.request(
                        root / "broker.sock",
                        f"workspace-two-page-{index}",
                        "page.get_title",
                        session=other_session,
                    )
                self.request(
                    root / "broker.sock",
                    "failed-request-status",
                    "request.status",
                    {"request_id": "not-present"},
                )
                failed_close = self.request(
                    root / "broker.sock",
                    "failed-tab-close",
                    "tab.close",
                    {"tab_id": "tab-missing"},
                )
                failed_close_history = self.request(
                    root / "broker.sock",
                    "failed-tab-close-history",
                    "logs.list",
                    {
                        "failed": True,
                        "full": True,
                        "operation": "tab.close",
                    },
                )
                scoped = run_cli(
                    root,
                    ("logs", "--operation", "page.get_title", "--json"),
                )
                history = run_cli(root, ("logs", "--json"))
                next_before = json.loads(history.stdout)["result"]["next_before"]
                next_page = run_cli(
                    root,
                    ("logs", "--before", str(next_before), "--json"),
                )
                filtered = run_cli(
                    root,
                    (
                        "logs",
                        "--failed",
                        "--since",
                        "24h",
                        "--operation",
                        "request.status",
                        "--json",
                    ),
                )
                expired = run_cli(
                    root,
                    ("logs", "--before", "1", "--json"),
                )
                bounded_export = self.request(
                    root / "broker.sock",
                    "bounded-export",
                    "logs.export",
                    {"operation": "page.get_title"},
                )
                exported = self.request(
                    root / "broker.sock",
                    "full-export",
                    "logs.export",
                    {"operation": "page.get_title", "full": True},
                )

        self.assertEqual(0, scoped.returncode, scoped.stderr)
        self.assertEqual(0, history.returncode, history.stderr)
        self.assertEqual(0, next_page.returncode, next_page.stderr)
        self.assertEqual(0, filtered.returncode, filtered.stderr)
        self.assertEqual(0, expired.returncode, expired.stderr)
        self.assertEqual("succeeded", bounded_export["status"])
        self.assertEqual("succeeded", exported["status"])
        self.assertEqual("not_found", error_of(failed_close)["code"])
        failed_close_records = _records(failed_close_history)
        self.assertTrue(
            any(
                record["operation"] == "tab.close"
                and record["outcome"] == "failed"
                and record["error_code"] == "not_found"
                for record in failed_close_records
            )
        )
        scoped_records = json.loads(scoped.stdout)["result"]["records"]
        history_records = json.loads(history.stdout)["result"]["records"]
        next_records = json.loads(next_page.stdout)["result"]["records"]
        filtered_records = json.loads(filtered.stdout)["result"]["records"]
        expired_result = json.loads(expired.stdout)["result"]
        self.assertTrue(expired_result["records"])
        self.assertTrue(expired_result["cursor_expired"])
        bounded_export_result = result_of(bounded_export)
        exported_content = cast("str", result_of(exported)["content"])
        exported_records = [json.loads(line) for line in exported_content.splitlines()]
        self.assertTrue(scoped_records)
        self.assertTrue(
            all(
                record["session_id"] == DEFAULT_WORKSPACE_ID
                and record["operation"] == "page.get_title"
                for record in scoped_records
            )
        )
        self.assertEqual(
            {DEFAULT_WORKSPACE_ID},
            {record.get("session_id") for record in history_records},
        )
        self.assertEqual(100, len(history_records))
        self.assertTrue(next_records)
        self.assertTrue(
            all(record["sequence"] < next_before for record in next_records)
        )
        self.assertTrue(
            all(
                record["session_id"] == DEFAULT_WORKSPACE_ID
                and record["operation"] == "request.status"
                and record["outcome"] == "failed"
                for record in filtered_records
            )
        )
        self.assertIn("next_before", bounded_export_result)
        continuation = cast("list[str]", bounded_export_result["recovery"])[0]
        self.assertEqual(
            "logs.export", parse_command(shlex.split(continuation)[1:]).operation
        )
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
            all(
                record["session_id"] == DEFAULT_WORKSPACE_ID
                for record in exported_records
            )
        )
        for secret in (
            "workspace-one-history-secret",
            "workspace-two-history-secret",
            other_session,
        ):
            self.assertNotIn(
                secret,
                scoped.stdout
                + history.stdout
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
                        f"title-{index}",
                        "page.get_title",
                    )
                first = self.request(
                    root / "broker.sock",
                    "first-log-page",
                    "logs.list",
                )
                first_result = result_of(first)
                next_before = first_result["next_before"]
                second = self.request(
                    root / "broker.sock",
                    "second-log-page",
                    "logs.list",
                    {"before_sequence": next_before},
                )
                exported = self.request(
                    root / "broker.sock",
                    "bounded-export",
                    "logs.export",
                )

        first_records = _records(first)
        second_records = _records(second)
        self.assertEqual(100, len(first_records))
        self.assertTrue(second_records)
        self.assertGreater(
            cast("int", first_records[-1]["sequence"]),
            cast("int", second_records[0]["sequence"]),
        )
        self.assertEqual(
            set(),
            {record["sequence"] for record in first_records}
            & {record["sequence"] for record in second_records},
        )
        export_result = result_of(exported)
        exported_lines = cast("str", export_result["content"]).splitlines()
        self.assertTrue(exported_lines)
        self.assertTrue(
            all(isinstance(json.loads(line), dict) for line in exported_lines)
        )
        recovery = cast("list[str]", export_result["recovery"])[0]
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
                    "unknown-operation",
                    unknown_operation,
                )
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                logs = self.request(
                    root / "broker.sock",
                    "unknown-operation-logs",
                    "logs.list",
                )

            stored = b"".join(
                path.read_bytes()
                for path in journal_directory.glob("operational-journal.sqlite3*")
            )

        self.assertEqual("unsupported_operation", error_of(terminal)["code"])
        request_records = [
            record
            for record in _records(logs)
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
                    "before-large-filter",
                    "page.get_title",
                )
                since_underflow = self.request(
                    root / "broker.sock",
                    "large-since-underflow",
                    "logs.list",
                    {"since_ms": 10**15},
                )
                since_overflow = self.request(
                    root / "broker.sock",
                    "large-since-overflow",
                    "logs.list",
                    {"since_ms": 10**18},
                )
                before = self.request(
                    root / "broker.sock",
                    "large-before",
                    "logs.list",
                    {"before_sequence": 10**19},
                )
                for index in range(101):
                    self.request(
                        root / "broker.sock",
                        f"oversized-since-click-{index}",
                        "page.click",
                        {"ref": "@e999"},
                    )
                oversized_continuation = self.request(
                    root / "broker.sock",
                    "oversized-since-continuation",
                    "logs.list",
                    {
                        "failed": True,
                        "since_ms": 10**1_000,
                        "operation": "page.click",
                    },
                )

        self.assertEqual("succeeded", since_underflow["status"])
        self.assertTrue(_records(since_underflow))
        self.assertEqual("succeeded", since_overflow["status"])
        self.assertTrue(_records(since_overflow))
        self.assertEqual("succeeded", before["status"])
        self.assertTrue(_records(before))
        self.assertEqual("succeeded", oversized_continuation["status"])
        recovery = cast("list[str]", result_of(oversized_continuation)["recovery"])[0]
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
                    "filtered-log-page",
                    "logs.list",
                    filters,
                )
                export = self.request(
                    root / "broker.sock",
                    "filtered-log-export",
                    "logs.export",
                    filters,
                )

        for operation, response in (
            ("logs.list", page),
            ("logs.export", export),
        ):
            result = result_of(response)
            recovery = cast("list[str]", result["recovery"])[0]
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
        arguments = ("logs", "--operation", "page.get_title", "--json")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            journal_directory = root / "journal"
            factory = lambda: SQLiteJournal.open(journal_directory)
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                self.request(
                    root / "broker.sock",
                    "before-restart",
                    "page.get_title",
                )
                before_restart = run_cli(
                    root, ("logs", "--operation", "page.get_title")
                )
                before_json = run_cli(root, arguments)
            with RunningBroker(self.broker(root, FakeDriver(), factory)):
                after_restart = run_cli(root, ("logs", "--operation", "page.get_title"))
                after_json = run_cli(root, arguments)

        self.assertEqual(0, before_restart.returncode)
        self.assertEqual(0, after_restart.returncode)
        self.assertEqual(0, before_json.returncode, before_json.stderr)
        self.assertEqual(0, after_json.returncode, after_json.stderr)
        self.assertIn("page.get_title", before_restart.stdout)
        self.assertIn("page.get_title", after_restart.stdout)
        before_records = json.loads(before_json.stdout)["result"]["records"]
        after_records = json.loads(after_json.stdout)["result"]["records"]
        self.assertTrue(before_records)
        self.assertTrue(after_records)
        self.assertEqual(
            [record["event_type"] for record in before_records],
            [record["event_type"] for record in after_records],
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
                    "seed-filterable-journal-failure",
                    "tab.close",
                    {"tab_id": "tab-missing"},
                )
                failed = self.request(
                    root / "broker.sock",
                    "failed-query",
                    "logs.list",
                )
                request_status = self.request(
                    root / "broker.sock",
                    "request-status-after-query-failure",
                    "request.status",
                    {"request_id": "failed-query"},
                )
                logs = self.request(
                    root / "broker.sock",
                    "logs-after-query-failure",
                    "logs.list",
                )
                filters: dict[str, object] = {
                    "failed": True,
                    "full": True,
                    "operation": "tab.close",
                }
                filtered_logs = self.request(
                    root / "broker.sock",
                    "filtered-logs-after-query-failure",
                    "logs.list",
                    filters,
                )
                filtered_export = self.request(
                    root / "broker.sock",
                    "filtered-export-after-query-failure",
                    "logs.export",
                    filters,
                )

        self.assertEqual("journal_failed", error_of(failed)["code"])
        self.assertEqual("journal_failed", error_of(request_status)["code"])
        self.assertEqual("succeeded", logs["status"])
        filtered_records = _records(filtered_logs)
        self.assertTrue(filtered_records)
        self.assertTrue(
            all(
                record["operation"] == "tab.close"
                and record["outcome"] in {"failed", "rejected", "unknown"}
                for record in filtered_records
            )
        )
        self.assertEqual("succeeded", filtered_export["status"])
        exported_records = [
            json.loads(line)
            for line in cast("str", result_of(filtered_export)["content"]).splitlines()
        ]
        self.assertTrue(exported_records)
        self.assertTrue(
            all(
                record["operation"] == "tab.close"
                and record["outcome"] in {"failed", "rejected", "unknown"}
                for record in exported_records
            )
        )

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
                            request_id="acceptance-journal-failure",
                            operation="page.get_title",
                            arguments={},
                        )
                        try:
                            error = receive_message(connection)
                            self.assertEqual("error", error["type"])
                            self.assertEqual("journal_failed", error_of(error)["code"])
                            with self.assertRaises(RuntimeError):
                                receive_message(connection)
                        finally:
                            connection.close()
                        rejected = self.request(
                            root / "broker.sock",
                            "request-after-admission-failure",
                            "page.get_title",
                        )

                self.assertEqual("journal_failed", error_of(rejected)["code"])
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
                    "start-browser-on-demand",
                    "page.get_title",
                )
                rejected = self.request(
                    root / "broker.sock",
                    "request-after-journal-failure",
                    "page.get_title",
                )

        self.assertEqual("journal_failed", error_of(failed)["code"])
        self.assertEqual([], driver.start_calls)
        self.assertEqual("journal_failed", error_of(rejected)["code"])
        self.assertEqual([], driver.recover_calls)

    def test_concurrent_active_and_queued_work_drains_without_replay_or_deadlock(
        self,
    ) -> None:
        other_session = "a7" * 32
        driver = _BlockingTitleDriver()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            broker = Broker(
                root / "broker.sock",
                driver=driver,
                journal_factory=lambda: _FailureInjectionJournal.open(
                    FailurePlan(append_on=frozenset({16}))
                ),
            )
            with RunningBroker(broker):
                active = open_command_request(
                    root / "broker.sock",
                    request_id="active-observation",
                    operation="page.get_title",
                    arguments={},
                )
                self.assertEqual("accepted", receive_message(active)["type"])
                self.assertTrue(driver.title_gate.entered.wait(HANG_GUARD_SECONDS))

                concurrent = self.request(
                    root / "broker.sock",
                    "trigger-failure",
                    "page.get_url",
                    session=other_session,
                )
                queued = open_command_request(
                    root / "broker.sock",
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
        self.assertEqual("journal_failed", error_of(queued_terminal)["code"])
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
                    FailurePlan(append_on=frozenset({3}))
                ),
            )
            with RunningBroker(broker, start_browser=False) as running:
                running.launch_browser()
                rejected = self.request(
                    root / "broker.sock",
                    "request-after-start-failure",
                    "page.get_title",
                )

        self.assertEqual("journal_failed", error_of(rejected)["code"])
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
                    "snapshot",
                    "page.snapshot",
                )
                terminal = self.request(
                    root / "broker.sock",
                    "uncertain-click",
                    "page.click",
                    {"ref": "@e1"},
                )

        self.assertEqual("succeeded", snapshot["status"])
        self.assertEqual("unknown_outcome", error_of(terminal)["code"])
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
                    FailurePlan(append_on=frozenset({12}))
                ),
            )
            with RunningBroker(broker):
                self.request(
                    root / "broker.sock",
                    "snapshot-before-click",
                    "page.snapshot",
                )
                terminal = self.request(
                    root / "broker.sock",
                    "known-click",
                    "page.click",
                    {"ref": "@e1"},
                )
                rejected = self.request(
                    root / "broker.sock",
                    "after-failure",
                    "page.get_title",
                )

        self.assertEqual("succeeded", terminal["status"])
        self.assertEqual("journal_failed", error_of(rejected)["code"])
        self.assertEqual(1, len(driver.action_calls))
        self.assertGreaterEqual(len(driver.stop_calls), 1)
        self.assertEqual([], driver.recover_calls)


if __name__ == "__main__":
    unittest.main()
