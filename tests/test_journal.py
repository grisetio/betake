from __future__ import annotations

import dataclasses
import os
import sqlite3
import stat
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from enum import Enum
from pathlib import Path
from types import UnionType
from typing import Any, cast, get_args, get_origin, get_type_hints
from unittest import mock
from uuid import UUID

from betake._journal_failure import FailurePlan, _FailureInjectionJournal
from betake.driver import BrowserMode, LaunchConfiguration
from betake.journal import (
    _EVENT_CODECS,
    _JOURNAL_COLUMNS,
    MAX_SQLITE_INTEGER,
    SCHEMA_VERSION,
    BrokerEvent,
    BrokerPhase,
    BrowserEvent,
    BrowserPhase,
    CaptureEvent,
    CapturePhase,
    CommittedEvent,
    CredentialAction,
    CredentialEvent,
    DiagnosticStage,
    DriverFailureEvent,
    EventContext,
    EventOutcome,
    EventScope,
    HandoffEvent,
    HandoffPhase,
    JournalError,
    JournalEvent,
    JournalQuery,
    JournalValidationError,
    LaunchEvent,
    MachineIdentityEvent,
    OwnershipEvent,
    OwnershipKind,
    PageLoadEvent,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RequestUsage,
    RetentionEvent,
    RetentionPolicy,
    SanitizedCause,
    SQLiteJournal,
    StateDomain,
    StateTransition,
    StateValue,
    WarningEvent,
    WarningKind,
    _decode,
    _encoded_fields,
    _event_size,
    project_record,
)
from betake.machine_identity import IdentityField
from betake.page_classifier import PageClass
from betake.session import session_identity
from tests.journal_schema_support import drop_usage_schema

BROKER_ID = UUID("11111111-1111-4111-8111-111111111111")
TRACE_ID = UUID("22222222-2222-4222-8222-222222222222")
ARTIFACT_ID = UUID("aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa")
WORKSPACE_ID = "workspace-33333333-3333-4333-8333-333333333333"
NOW = datetime(2026, 1, 2, 3, 4, 5, tzinfo=UTC)
LAUNCH = LaunchConfiguration(BrowserMode.HEADED, "build-1", ("a@1",), "0" * 16)
CONTAINER_ORIGINS = frozenset({UnionType, tuple, frozenset})
CLOSED_FIELD_TYPES = (Enum, bool, int, UUID, type(None))
CHECKED_TEXT_FIELDS = frozenset(
    {
        "RequestEvent.operation",
        "RequestEvent.error_code",
        "RequestUsage.tab",
        "RequestUsage.site",
        "RequestUsage.ref_origin",
        "RequestUsage.late_download_after",
        "RequestUsage.hint",
        "RequestUsage.skill_hash",
        "DriverFailureEvent.operation",
        "BrowserEvent.error_code",
        "CredentialEvent.error_code",
        "CaptureEvent.operation",
        "PageLoadEvent.rule",
        "PageLoadEvent.flags",
        "PageLoadEvent.launch_config",
        "LaunchConfiguration.identity_digest",
    }
)
UNCHECKED_TEXT_FIELDS = frozenset(
    {
        "EventScope.workspace_id",
        "PageLoadEvent.site",
        "PageLoadEvent.vendor",
        "LaunchConfiguration.browser_build",
        "LaunchConfiguration.addons",
        "MachineIdentityEvent.old",
        "MachineIdentityEvent.new",
    }
)


def stored_events(directory: Path) -> tuple[CommittedEvent, ...]:
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.row_factory = sqlite3.Row
    try:
        rows = connection.execute(
            "SELECT * FROM journal_events ORDER BY sequence DESC"
        ).fetchall()
    finally:
        connection.close()
    return tuple(_decode(row) for row in rows)


class JournalContractTests(unittest.TestCase):
    def test_default_clock_writes_utc_timestamps(self) -> None:
        event = RequestEvent(
            context=EventContext(
                broker_instance_id=BROKER_ID,
                trace_id=TRACE_ID,
                scope=EventScope.workspace(WORKSPACE_ID),
            ),
            phase=RequestPhase.ACCEPTED,
            operation="page.snapshot",
        )
        with tempfile.TemporaryDirectory() as temporary:
            journal = SQLiteJournal.open(Path(temporary) / "journal")
            committed = journal.append(event)
            journal.close()

        self.assertEqual(UTC, committed.timestamp.tzinfo)

    def test_committed_event_survives_reopen_with_a_monotonic_sequence(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            event = RequestEvent(
                context=EventContext(
                    broker_instance_id=BROKER_ID,
                    trace_id=TRACE_ID,
                    scope=EventScope.workspace(WORKSPACE_ID),
                    browser_generation=4,
                ),
                phase=RequestPhase.TERMINAL,
                operation="page.snapshot",
                outcome=EventOutcome.FAILED,
                error_code="wait_timeout",
                queue_duration_us=1200,
                execution_duration_us=3400,
            )

            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            first = journal.append(event)
            journal.close()

            reopened = SQLiteJournal.open(directory, clock=lambda: NOW)
            second = reopened.append(event)
            page = reopened.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery(limit=10)
            )
            reopened.close()

            self.assertEqual((1, 2), (first.sequence, second.sequence))
            self.assertEqual((2, 1), tuple(item.sequence for item in page.records))
            self.assertEqual(NOW, page.records[0].timestamp)
            self.assertEqual(event, page.records[0].event)

    def test_v2_journal_is_refused_without_rewriting_committed_rows(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            scope=EventScope.system(),
            browser_generation=3,
        )
        browser = BrowserEvent(
            context,
            BrowserPhase.FAILED,
            EventOutcome.FAILED,
            error_code="browser_crashed",
        )
        credential = CredentialEvent(
            EventContext(BROKER_ID, EventScope.system()),
            CredentialAction.ROTATED,
            EventOutcome.FAILED,
        )

        def legacy_record_bytes(event: JournalEvent, payload: tuple[str, ...]) -> int:
            return 64 + sum(
                len(value.encode("utf-8"))
                for value in (
                    event.event_type,
                    str(event.context.broker_instance_id),
                    ""
                    if event.context.trace_id is None
                    else str(event.context.trace_id),
                    event.context.scope.kind.value,
                    event.context.scope.workspace_id or "",
                    *payload,
                )
            )

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            browser_record = journal.append(browser)
            credential_record = journal.append(credential)
            journal.close()

            connection = sqlite3.connect(directory / "operational-journal.sqlite3")
            connection.execute("DROP TRIGGER journal_events_immutable")
            connection.execute(
                "UPDATE journal_events SET outcome = NULL, error_code = NULL, "
                "record_bytes = ? WHERE sequence = ?",
                (
                    legacy_record_bytes(browser, (browser.phase.value,)),
                    browser_record.sequence,
                ),
            )
            connection.execute(
                "UPDATE journal_events SET operation = NULL, error_code = NULL, "
                "record_bytes = ? WHERE sequence = ?",
                (
                    legacy_record_bytes(
                        credential,
                        (credential.action.value, credential.outcome.value),
                    ),
                    credential_record.sequence,
                ),
            )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = 2 WHERE singleton = 1"
            )
            connection.execute(
                "CREATE TRIGGER journal_events_immutable "
                "BEFORE UPDATE ON journal_events "
                "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
            )
            connection.commit()
            connection.close()

            with self.assertRaisesRegex(JournalError, "schema version"):
                SQLiteJournal.open(directory, clock=lambda: NOW)
            connection = sqlite3.connect(directory / "operational-journal.sqlite3")
            version = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()[0]
            rows = connection.execute(
                "SELECT sequence, operation, outcome, error_code, record_bytes "
                "FROM journal_events ORDER BY sequence"
            ).fetchall()
            trigger = connection.execute(
                "SELECT 1 FROM sqlite_master WHERE type = 'trigger' "
                "AND name = 'journal_events_immutable'"
            ).fetchone()
            connection.close()

        self.assertEqual(2, version)
        self.assertEqual(
            [
                (
                    browser_record.sequence,
                    None,
                    None,
                    None,
                    legacy_record_bytes(browser, (browser.phase.value,)),
                ),
                (
                    credential_record.sequence,
                    None,
                    EventOutcome.FAILED.value,
                    None,
                    legacy_record_bytes(
                        credential,
                        (credential.action.value, credential.outcome.value),
                    ),
                ),
            ],
            rows,
        )
        self.assertIsNotNone(trigger)

    def test_terminal_request_error_codes_are_typed_and_phase_scoped(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        with self.assertRaises(JournalValidationError):
            RequestEvent(
                context=context,
                phase=RequestPhase.ACCEPTED,
                operation="page.snapshot",
                error_code="wait_timeout",
            )
        with self.assertRaises(JournalValidationError):
            RequestEvent(
                context=context,
                phase=RequestPhase.TERMINAL,
                operation="page.snapshot",
                outcome=EventOutcome.FAILED,
                error_code="raw_exception",
            )
        with self.assertRaises(JournalValidationError):
            RequestEvent(
                context=context,
                phase=RequestPhase.TERMINAL,
                operation="page.snapshot",
                outcome=EventOutcome.SUCCEEDED,
                error_code="wait_timeout",
            )

    def test_browser_and_credential_events_reject_invalid_failure_shapes(self) -> None:
        context = EventContext(BROKER_ID, EventScope.system())
        invalid_events = (
            lambda: BrowserEvent(context, BrowserPhase.STARTED, EventOutcome.FAILED),
            lambda: BrowserEvent(context, BrowserPhase.FAILED),
            lambda: BrowserEvent(
                context,
                BrowserPhase.STARTED,
                EventOutcome.SUCCEEDED,
                error_code="wait_timeout",
            ),
            lambda: BrowserEvent(
                context,
                BrowserPhase.FAILED,
                EventOutcome.FAILED,
                error_code="raw_exception",
            ),
            lambda: BrowserEvent(
                context,
                BrowserPhase.STARTED,
                previous_state=StateValue.RUNNING,
            ),
            lambda: CredentialEvent(
                context,
                CredentialAction.CLOSED,
                EventOutcome.SUCCEEDED,
                error_code="not_found",
            ),
            lambda: CredentialEvent(
                context,
                CredentialAction.CLOSED,
                EventOutcome.FAILED,
                error_code="raw_exception",
            ),
        )
        for constructor in invalid_events:
            with (
                self.subTest(constructor=constructor),
                self.assertRaises(JournalValidationError),
            ):
                constructor()

    def test_journal_rejects_untyped_or_undeclared_event_data(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        driver_failure = DriverFailureEvent(
            context=context,
            operation="page.snapshot",
            stage=DiagnosticStage.SNAPSHOT_CAPTURE,
            cause=SanitizedCause.ENGINE_TRANSPORT_FAILURE,
        )
        with tempfile.TemporaryDirectory() as temporary:
            journal = SQLiteJournal.open(Path(temporary) / "journal", clock=lambda: NOW)
            committed = journal.append(driver_failure)

            prohibited = (
                {"message": "raw exception"},
                RuntimeError("raw exception"),
                "raw exception",
            )
            for value in prohibited:
                with (
                    self.subTest(value=type(value).__name__),
                    self.assertRaises(JournalValidationError),
                ):
                    journal.append(cast("JournalEvent", value))
            journal.close()

        self.assertEqual(driver_failure, committed.event)
        with self.assertRaises(JournalValidationError):
            DriverFailureEvent(
                context=context,
                operation="https://secret.example/path",
                stage=DiagnosticStage.SNAPSHOT_CAPTURE,
                cause=SanitizedCause.ENGINE_TRANSPORT_FAILURE,
            )
        with self.assertRaises(JournalValidationError):
            DriverFailureEvent(
                context=context,
                operation="page.snapshot",
                stage=DiagnosticStage.SNAPSHOT_CAPTURE,
                cause=cast(
                    "SanitizedCause", "engine exploded at https://secret.example"
                ),
            )
        with self.assertRaises(TypeError):
            RequestEvent(
                context=context,
                phase=RequestPhase.ACCEPTED,
                operation="page.snapshot",
                arguments={"url": "https://secret.example"},  # pyright: ignore[reportCallIssue]
            )

    def test_every_declared_event_type_has_one_storage_owner(self) -> None:
        self.assertEqual(frozenset(get_args(JournalEvent)), frozenset(_EVENT_CODECS))

    def test_unsupported_event_types_fail_through_the_documented_errors(self) -> None:
        foreign = object()
        with self.assertRaises(JournalValidationError):
            _event_size(cast("JournalEvent", foreign))
        with self.assertRaises(JournalValidationError):
            _encoded_fields(cast("JournalEvent", foreign))
        with self.assertRaises(JournalError):
            _decode(cast("sqlite3.Row", {"event_type": "mystery"}))

    def test_integer_fields_reject_values_outside_sqlite_bounds(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        too_large = MAX_SQLITE_INTEGER + 1
        invalid_constructors = (
            lambda: EventContext(
                broker_instance_id=BROKER_ID,
                scope=EventScope.system(),
                browser_generation=too_large,
            ),
            lambda: RequestEvent(
                context=context,
                phase=RequestPhase.TERMINAL,
                operation="page.snapshot",
                outcome=EventOutcome.SUCCEEDED,
                queue_duration_us=too_large,
            ),
            lambda: RetentionEvent(
                EventContext(broker_instance_id=BROKER_ID, scope=EventScope.system()),
                pruned_records=too_large,
            ),
            lambda: JournalQuery(before_sequence=too_large),
        )
        for constructor in invalid_constructors:
            with (
                self.subTest(constructor=constructor),
                self.assertRaises(JournalValidationError),
            ):
                constructor()

    def test_prohibited_runtime_data_has_no_valid_event_field(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        prohibited = {
            "credential": "credential-secret-01",
            "verifier": "verifier-secret-02",
            "cookies": "cookie-secret-03",
            "profile": "profile-secret-04",
            "arguments": "argument-secret-05",
            "result": "result-secret-06",
            "page_data": "page-secret-07",
            "url": "https://secret-08.example/path",
            "ref": "@secret-ref-09",
            "screenshot": "screenshot-secret-10",
            "download": "download-secret-11",
            "exception": "exception-secret-12",
        }
        for field, value in prohibited.items():
            with self.subTest(field=field), self.assertRaises(TypeError):
                RequestEvent(
                    context=context,
                    phase=RequestPhase.ACCEPTED,
                    operation="page.snapshot",
                    **{field: value},  # pyright: ignore[reportArgumentType]
                )

        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            journal.append(
                RequestEvent(
                    context=context,
                    phase=RequestPhase.ACCEPTED,
                    operation="page.snapshot",
                )
            )
            stored = b"".join(path.read_bytes() for path in directory.iterdir())
            journal.close()

        for value in prohibited.values():
            with self.subTest(value=value):
                self.assertNotIn(value.encode(), stored)

    def test_only_approved_event_fields_can_hold_text(self) -> None:
        text_fields: set[str] = set()
        open_fields: set[str] = set()
        pending: list[type] = list(_EVENT_CODECS)
        seen: set[type] = set()
        while pending:
            owner = pending.pop()
            if owner in seen:
                continue
            seen.add(owner)
            hints = get_type_hints(owner)
            for field in dataclasses.fields(owner):
                name = f"{owner.__name__}.{field.name}"
                annotations: list[object] = [hints[field.name]]
                while annotations:
                    annotation = annotations.pop()
                    arguments = get_args(annotation)
                    if arguments:
                        if get_origin(annotation) not in CONTAINER_ORIGINS:
                            open_fields.add(name)
                        annotations.extend(
                            argument for argument in arguments if argument is not ...
                        )
                    elif annotation is str:
                        text_fields.add(name)
                    elif isinstance(annotation, type) and dataclasses.is_dataclass(
                        annotation
                    ):
                        pending.append(annotation)
                    elif not (
                        isinstance(annotation, type)
                        and issubclass(annotation, CLOSED_FIELD_TYPES)
                    ):
                        open_fields.add(name)
        self.assertEqual(set(), open_fields)
        self.assertEqual(
            CHECKED_TEXT_FIELDS | UNCHECKED_TEXT_FIELDS, frozenset(text_fields)
        )

    def test_checked_text_fields_refuse_a_secret(self) -> None:
        secret = "token-SECRET-value"
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        terminal = RequestEvent(
            context=context,
            phase=RequestPhase.TERMINAL,
            operation="page.snapshot",
            outcome=EventOutcome.FAILED,
            error_code="queue_timeout",
        )
        usage = RequestUsage(
            tab="t1", site="example.com", ref_origin="page.snapshot", ref_age=0
        )
        page_load = PageLoadEvent(
            context,
            "example.com",
            PageClass.CHALLENGE,
            "cloudflare",
            "cloudflare_challenge_title",
            launch_config=LAUNCH.config_id,
        )
        bases: dict[str, object] = {
            "RequestEvent": terminal,
            "RequestUsage": usage,
            "DriverFailureEvent": DriverFailureEvent(
                context,
                "page.snapshot",
                DiagnosticStage.SNAPSHOT_CAPTURE,
                SanitizedCause.ENGINE_TRANSPORT_FAILURE,
            ),
            "BrowserEvent": BrowserEvent(
                context,
                BrowserPhase.FAILED,
                EventOutcome.FAILED,
                "queue_timeout",
            ),
            "CredentialEvent": CredentialEvent(
                context, CredentialAction.CREATED, EventOutcome.SUCCEEDED
            ),
            "CaptureEvent": CaptureEvent(context, CapturePhase.ARMED, "page.snapshot"),
            "PageLoadEvent": page_load,
            "LaunchConfiguration": LAUNCH,
        }
        for name in sorted(CHECKED_TEXT_FIELDS):
            owner, field = name.split(".")
            base = bases[owner]
            value = getattr(base, field)
            replacement = (secret,) if isinstance(value, tuple) else secret
            with (
                self.subTest(field=name),
                self.assertRaises(JournalValidationError),
            ):
                changed = dataclasses.replace(cast("Any", base), **{field: replacement})
                if owner == "LaunchConfiguration":
                    LaunchEvent(context, changed)

    def test_closed_event_kinds_round_trip_and_queries_enforce_scope(self) -> None:
        system = EventContext(broker_instance_id=BROKER_ID, scope=EventScope.system())
        workspace = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
            browser_generation=7,
        )
        events = (
            BrokerEvent(system, BrokerPhase.STARTED),
            BrowserEvent(system, BrowserPhase.RECOVERED),
            OwnershipEvent(workspace, OwnershipKind.TAB_OPENED),
            CredentialEvent(system, CredentialAction.ROTATED, EventOutcome.SUCCEEDED),
            WarningEvent(workspace, WarningKind.OUTPUT_TRUNCATED),
            DriverFailureEvent(
                workspace,
                "page.snapshot",
                DiagnosticStage.PARSING,
                SanitizedCause.INVALID_LINE_SHAPE,
            ),
            RetentionEvent(system, pruned_records=4),
            CaptureEvent(
                system,
                CapturePhase.ARMED,
                operation="page.snapshot",
            ),
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            for event in events:
                journal.append(event)
            workspace_records = journal.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery(limit=20)
            ).records
            journal.close()
            stored_records = stored_events(directory)

        self.assertEqual(
            tuple(reversed(events)), tuple(item.event for item in stored_records)
        )
        expected_workspace = tuple(
            reversed(
                tuple(
                    event for event in events if event.context.scope == workspace.scope
                )
            )
        )
        self.assertEqual(
            expected_workspace, tuple(item.event for item in workspace_records)
        )

    def test_a_machine_identity_change_keeps_its_old_and_new_values(self) -> None:
        system = EventContext(BROKER_ID, EventScope.system())
        events = (
            MachineIdentityEvent(system, IdentityField.TIME_ZONE, None, "UTC"),
            MachineIdentityEvent(
                system, IdentityField.TIME_ZONE, "UTC", "Europe/Paris"
            ),
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            committed = [journal.append(event) for event in events]
            journal.close()
            stored_records = stored_events(directory)

        self.assertEqual(
            tuple(reversed(events)), tuple(item.event for item in stored_records)
        )
        projected = project_record(committed[1])
        self.assertEqual("machine_identity.time_zone", projected["event_type"])
        self.assertEqual("UTC", projected["state_from"])
        self.assertEqual("Europe/Paris", projected["state_to"])
        self.assertNotIn("state_from", project_record(committed[0]))
        with self.assertRaises(JournalValidationError):
            MachineIdentityEvent(system, cast("IdentityField", "tz"), None, "UTC")

    def test_capture_completion_projects_only_opaque_artifact_metadata(self) -> None:
        context = EventContext(BROKER_ID, EventScope.workspace(WORKSPACE_ID))
        completed = CaptureEvent(
            context,
            CapturePhase.COMPLETED,
            "page.snapshot",
            artifact_id=ARTIFACT_ID,
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            committed = journal.append(completed)
            page = journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
            journal.close()
            stored = b"".join(path.read_bytes() for path in directory.iterdir())

        projected = project_record(committed)
        queried_event = page.records[0].event
        self.assertEqual(completed, queried_event)
        self.assertEqual(str(ARTIFACT_ID), projected["artifact_id"])
        self.assertEqual("capture.completed", projected["event_type"])
        self.assertEqual("page.snapshot", projected["operation"])
        self.assertEqual("capture", projected["state_domain"])
        self.assertEqual("armed", projected["state_from"])
        self.assertEqual("completed", projected["state_to"])
        self.assertIsInstance(queried_event, CaptureEvent)
        if not isinstance(queried_event, CaptureEvent):
            self.fail("capture query returned a non-capture event")
        self.assertEqual(ARTIFACT_ID, queried_event.artifact_id)
        self.assertNotIn(b"captured page content", stored)

        with self.assertRaises(JournalValidationError):
            CaptureEvent(
                context,
                CapturePhase.ARMED,
                "page.snapshot",
                artifact_id=ARTIFACT_ID,
            )
        with self.assertRaises(JournalValidationError):
            CaptureEvent(
                context,
                CapturePhase.COMPLETED,
                "page.snapshot",
                artifact_id=cast("UUID", "capture-content-secret"),
            )
        with self.assertRaises(TypeError):
            CaptureEvent(
                context,
                CapturePhase.COMPLETED,
                "page.snapshot",
                artifact_id=ARTIFACT_ID,
                content="captured page content",  # pyright: ignore[reportCallIssue]
            )

    def test_v3_journal_fails_closed_without_migration(self) -> None:
        event = CaptureEvent(
            EventContext(BROKER_ID, EventScope.workspace(WORKSPACE_ID)),
            CapturePhase.COMPLETED,
            "page.snapshot",
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            original = journal.append(event)
            journal.close()

            database = directory / "operational-journal.sqlite3"
            connection = sqlite3.connect(database)
            connection.execute("DROP TRIGGER journal_events_immutable")
            connection.execute("ALTER TABLE journal_events DROP COLUMN artifact_id")
            connection.execute(
                "UPDATE journal_metadata SET schema_version = 3 WHERE singleton = 1"
            )
            connection.execute(
                "CREATE TRIGGER journal_events_immutable "
                "BEFORE UPDATE ON journal_events "
                "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
            )
            connection.commit()
            connection.close()

            with self.assertRaisesRegex(JournalError, "schema version is unsupported"):
                SQLiteJournal.open(directory, clock=lambda: NOW)
            connection = sqlite3.connect(database)
            schema_version = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()[0]
            columns = tuple(
                row[1]
                for row in connection.execute("PRAGMA table_info(journal_events)")
            )
            connection.close()

        self.assertEqual(3, schema_version)
        self.assertEqual(
            tuple(name for name in _JOURNAL_COLUMNS if name != "artifact_id"),
            columns,
        )
        self.assertIsNotNone(original)

    def test_a_journal_holding_done_and_cancelled_handoffs_still_opens(
        self,
    ) -> None:
        workspace = EventContext(
            BROKER_ID, EventScope.workspace(WORKSPACE_ID), TRACE_ID
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            for phase in (
                HandoffPhase.STARTED,
                HandoffPhase.DONE,
                HandoffPhase.STARTED,
                HandoffPhase.CANCELLED,
            ):
                journal.append(HandoffEvent(workspace, phase))
            journal.close()
            reopened = SQLiteJournal.open(directory, clock=lambda: NOW)
            reopened.close()

    def test_v7_journal_drops_operator_era_rows_when_migrated(self) -> None:
        workspace = EventContext(
            BROKER_ID, EventScope.workspace(WORKSPACE_ID), TRACE_ID
        )
        system = EventContext(BROKER_ID, EventScope.system())
        rotated = CredentialEvent(
            system, CredentialAction.ROTATED, EventOutcome.SUCCEEDED
        )
        ownership = OwnershipEvent(workspace, OwnershipKind.TAB_OPENED)
        request = RequestEvent(workspace, RequestPhase.ACCEPTED, "page.snapshot")
        events = (
            request,
            rotated,
            ownership,
            ownership,
            ownership,
            ownership,
            HandoffEvent(workspace, HandoffPhase.STARTED),
            request,
            rotated,
            RequestEvent(
                workspace,
                RequestPhase.TERMINAL,
                "page.read",
                outcome=EventOutcome.SUCCEEDED,
            ),
            ownership,
        )
        retagged = {
            2: "scope_kind = 'administrator', workspace_id = NULL",
            3: "event_type = 'ownership.tab_claimed'",
            4: "event_type = 'ownership.tab_released'",
            5: "event_type = 'ownership.unowned_tab_opened'",
            6: "event_type = 'ownership.unowned_tab_closed'",
            7: "event_type = 'takeover.started', state_domain = 'takeover'",
            8: "operation = 'admin.status'",
        }
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            database = directory / "operational-journal.sqlite3"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            committed = tuple(journal.append(event) for event in events)
            journal.close()
            connection = sqlite3.connect(database)
            connection.execute("DROP TRIGGER journal_events_immutable")
            drop_usage_schema(connection)
            for sequence, assignment in retagged.items():
                connection.execute(
                    f"UPDATE journal_events SET {assignment} WHERE sequence = ?",
                    (sequence,),
                )
            connection.execute(
                "UPDATE journal_metadata SET schema_version = 7 WHERE singleton = 1"
            )
            connection.execute(
                "CREATE TRIGGER journal_events_immutable "
                "BEFORE UPDATE ON journal_events "
                "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
            )
            connection.commit()
            connection.close()

            migrated = SQLiteJournal.open(directory, clock=lambda: NOW)
            workspace_page = migrated.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery()
            )
            appended = migrated.append(request)
            migrated.close()
            retained = stored_events(directory)[1:]
            connection = sqlite3.connect(database)
            version = connection.execute(
                "SELECT schema_version FROM journal_metadata WHERE singleton = 1"
            ).fetchone()[0]
            connection.close()

        kept = tuple(committed[index] for index in (0, 8, 9, 10))
        self.assertEqual(SCHEMA_VERSION, version)
        self.assertEqual(tuple(reversed(kept)), retained)
        self.assertEqual(
            tuple(reversed((kept[0], kept[2], kept[3]))), workspace_page.records
        )
        self.assertEqual(len(events) + 1, appended.sequence)

    def test_session_identity_is_accepted_by_journal_scopes(self) -> None:
        identity = session_identity("agent-session")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            event = RequestEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    trace_id=TRACE_ID,
                    scope=EventScope.workspace(identity.workspace_id),
                ),
                RequestPhase.ACCEPTED,
                "page.snapshot",
            )
            journal = SQLiteJournal.open(root / "journal", clock=lambda: NOW)
            committed = journal.append(event)
            page = journal.query(
                QueryScope.workspace(identity.workspace_id), JournalQuery()
            )
            journal.close()

        self.assertEqual((committed,), page.records)

    def test_workspace_query_never_returns_another_workspace(self) -> None:
        other_workspace_id = "workspace-44444444-4444-4444-8444-444444444444"
        events = (
            RequestEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    trace_id=TRACE_ID,
                    scope=EventScope.workspace(WORKSPACE_ID),
                ),
                RequestPhase.ACCEPTED,
                "page.snapshot",
            ),
            RequestEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    trace_id=TRACE_ID,
                    scope=EventScope.workspace(other_workspace_id),
                ),
                RequestPhase.ACCEPTED,
                "page.snapshot",
            ),
        )
        with tempfile.TemporaryDirectory() as temporary:
            journal = SQLiteJournal.open(Path(temporary) / "journal", clock=lambda: NOW)
            for event in events:
                journal.append(event)
            page = journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
            records = page.records
            journal.close()

        self.assertEqual((events[0],), tuple(record.event for record in records))
        self.assertEqual(
            (1, 1),
            (
                page.retained_range.oldest_sequence,
                page.retained_range.newest_sequence,
            ),
        )

    def test_query_filters_combine_and_use_stable_sequence_cursors(self) -> None:
        now = [NOW]
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        with tempfile.TemporaryDirectory() as temporary:
            journal = SQLiteJournal.open(
                Path(temporary) / "journal", clock=lambda: now[0]
            )
            journal.append(
                RequestEvent(
                    context=context,
                    phase=RequestPhase.TERMINAL,
                    operation="page.snapshot",
                    outcome=EventOutcome.SUCCEEDED,
                    execution_duration_us=1,
                )
            )
            now[0] += timedelta(seconds=1)
            failed = journal.append(
                RequestEvent(
                    context=context,
                    phase=RequestPhase.TERMINAL,
                    operation="page.snapshot",
                    outcome=EventOutcome.FAILED,
                    queue_duration_us=2,
                    execution_duration_us=3,
                )
            )
            now[0] += timedelta(seconds=1)
            journal.append(
                RequestEvent(
                    context=context,
                    phase=RequestPhase.TERMINAL,
                    operation="page.read",
                    outcome=EventOutcome.FAILED,
                )
            )
            page = journal.query(
                QueryScope.workspace(WORKSPACE_ID),
                JournalQuery(
                    before_sequence=failed.sequence + 1,
                    since=NOW + timedelta(milliseconds=500),
                    operation="page.snapshot",
                    failed_only=True,
                    trace_id=TRACE_ID,
                ),
            )
            journal.close()

        self.assertEqual((failed,), page.records)

    def test_failed_filter_includes_failed_rejected_and_unknown_outcomes(self) -> None:
        context = EventContext(
            broker_instance_id=BROKER_ID,
            trace_id=TRACE_ID,
            scope=EventScope.workspace(WORKSPACE_ID),
        )
        outcomes = tuple(EventOutcome)
        journal = _FailureInjectionJournal.open(clock=lambda: NOW)
        for outcome in outcomes:
            journal.append(
                RequestEvent(
                    context,
                    RequestPhase.TERMINAL,
                    "page.snapshot",
                    outcome=outcome,
                )
            )
        page = journal.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery(failed_only=True)
        )
        journal.close()

        actual_outcomes: set[EventOutcome] = set()
        for record in page.records:
            if not isinstance(record.event, RequestEvent):
                self.fail("failed-only query returned a non-request event")
            if record.event.outcome is None:
                self.fail("terminal request event has no outcome")
            actual_outcomes.add(record.event.outcome)
        self.assertEqual(
            {EventOutcome.FAILED, EventOutcome.REJECTED, EventOutcome.UNKNOWN},
            actual_outcomes,
        )

    def test_sqlite_and_failure_adapter_agree_on_every_query_filter(self) -> None:
        other_trace = UUID("44444444-4444-4444-8444-444444444444")
        other_workspace = "workspace-55555555-5555-5555-8555-555555555555"
        system = EventContext(broker_instance_id=BROKER_ID, scope=EventScope.system())
        workspace_scope = EventScope.workspace(WORKSPACE_ID)
        events = (
            RequestEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=TRACE_ID,
                    browser_generation=1,
                ),
                RequestPhase.TERMINAL,
                "page.snapshot",
                outcome=EventOutcome.FAILED,
                queue_duration_us=10,
                execution_duration_us=20,
            ),
            DriverFailureEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=TRACE_ID,
                    browser_generation=2,
                ),
                "page.read",
                DiagnosticStage.PARSING,
                SanitizedCause.INVALID_LINE_SHAPE,
            ),
            BrokerEvent(system, BrokerPhase.STARTED),
            BrowserEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=EventScope.system(),
                    trace_id=TRACE_ID,
                    browser_generation=3,
                ),
                BrowserPhase.RECOVERED,
            ),
            OwnershipEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=TRACE_ID,
                ),
                OwnershipKind.TAB_OPENED,
            ),
            CredentialEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=EventScope.system(),
                    trace_id=TRACE_ID,
                ),
                CredentialAction.ROTATED,
                EventOutcome.SUCCEEDED,
            ),
            WarningEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=other_trace,
                ),
                WarningKind.OUTPUT_TRUNCATED,
            ),
            RetentionEvent(system, pruned_records=3),
            CaptureEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=TRACE_ID,
                    browser_generation=5,
                ),
                CapturePhase.ARMED,
                "page.snapshot",
            ),
            RequestEvent(
                EventContext(
                    broker_instance_id=BROKER_ID,
                    scope=workspace_scope,
                    trace_id=TRACE_ID,
                ),
                RequestPhase.TERMINAL,
                "page.read",
                outcome=EventOutcome.REJECTED,
            ),
        )
        cases = (
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery()),
            (QueryScope.workspace(other_workspace), JournalQuery()),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(limit=3)),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(before_sequence=5)),
            (
                QueryScope.workspace(WORKSPACE_ID),
                JournalQuery(since=NOW + timedelta(seconds=6)),
            ),
            (
                QueryScope.workspace(WORKSPACE_ID),
                JournalQuery(operation="page.snapshot"),
            ),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(operation="page.read")),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(failed_only=True)),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(failed_only=False)),
            (QueryScope.workspace(WORKSPACE_ID), JournalQuery(trace_id=other_trace)),
            (
                QueryScope.workspace(WORKSPACE_ID),
                JournalQuery(
                    before_sequence=2,
                    since=NOW,
                    operation="page.snapshot",
                    failed_only=True,
                    trace_id=TRACE_ID,
                    limit=5,
                ),
            ),
        )
        clock = [NOW]
        with tempfile.TemporaryDirectory() as temporary:
            sqlite_journal = SQLiteJournal.open(
                Path(temporary) / "journal", clock=lambda: clock[0]
            )
            failure_journal = _FailureInjectionJournal.open(clock=lambda: clock[0])
            committed = []
            for event in events:
                committed.append(sqlite_journal.append(event))
                failure_journal.append(event)
                clock[0] += timedelta(seconds=1)
            for index, (scope, query) in enumerate(cases):
                with self.subTest(index=index):
                    self.assertEqual(
                        failure_journal.query(scope, query),
                        sqlite_journal.query(scope, query),
                    )
            sqlite_journal.close()
            failure_journal.close()
            all_records = stored_events(Path(temporary) / "journal")

        self.assertEqual(tuple(reversed(committed)), all_records)
        self.assertEqual(
            tuple(reversed(events)), tuple(record.event for record in all_records)
        )

    def test_event_vocabulary_covers_the_settled_operational_history(self) -> None:
        self.assertEqual(
            {"started", "clean_stopped", "journal_failed"},
            {item.value for item in BrokerPhase},
        )
        self.assertEqual(
            {
                "starting",
                "started",
                "stopping",
                "stopped",
                "failed",
                "recovery_started",
                "recovered",
            },
            {item.value for item in BrowserPhase},
        )
        self.assertEqual(
            {
                "workspace_created",
                "workspace_closed",
                "tab_opened",
                "tab_selected",
                "tab_closed",
            },
            {item.value for item in OwnershipKind},
        )
        self.assertEqual(
            {"created", "rotated", "closed"},
            {item.value for item in CredentialAction},
        )
        self.assertEqual(
            {"popup_limit", "output_bound", "output_truncated"},
            {item.value for item in WarningKind},
        )
        self.assertEqual(
            {"armed", "stopped", "completed", "expired", "purged", "failed"},
            {item.value for item in CapturePhase},
        )

        recovered = BrowserEvent(
            EventContext(broker_instance_id=BROKER_ID, scope=EventScope.system()),
            BrowserPhase.RECOVERED,
        )
        self.assertEqual(
            StateTransition(
                StateDomain.BROWSER, StateValue.RECOVERING, StateValue.RUNNING
            ),
            recovered.transition,
        )

    def test_retention_prunes_oldest_complete_records_by_age_and_size(self) -> None:
        event = RequestEvent(
            context=EventContext(
                broker_instance_id=BROKER_ID,
                trace_id=TRACE_ID,
                scope=EventScope.workspace(WORKSPACE_ID),
            ),
            phase=RequestPhase.ACCEPTED,
            operation="page.snapshot",
        )
        with tempfile.TemporaryDirectory() as temporary:
            now = [NOW]
            age_journal = SQLiteJournal.open(
                Path(temporary) / "age",
                clock=lambda: now[0],
                retention=RetentionPolicy(max_age=timedelta(days=30), max_bytes=10_000),
            )
            age_journal.append(event)
            now[0] += timedelta(days=31)
            age_journal.append(event)
            age_page = age_journal.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery(limit=10)
            )
            age_health = age_journal.health()
            age_journal.close()

            size_journal = SQLiteJournal.open(
                Path(temporary) / "size",
                clock=lambda: NOW,
                retention=RetentionPolicy(max_age=timedelta(days=30), max_bytes=500),
            )
            for _ in range(3):
                size_journal.append(event)
            size_page = size_journal.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery(limit=10)
            )
            size_health = size_journal.health()
            size_journal.close()

        self.assertEqual((2,), tuple(item.sequence for item in age_page.records))
        self.assertEqual(
            (2, 3),
            (
                age_health.retained_range.oldest_sequence,
                age_health.retained_range.newest_sequence,
            ),
        )
        self.assertTrue(age_health.pruning_occurred)
        self.assertEqual((3,), tuple(item.sequence for item in size_page.records))
        self.assertLessEqual(size_health.approximate_size_bytes, 500)
        self.assertTrue(size_health.pruning_occurred)

    def test_retention_summary_counts_pruning_caused_by_its_own_bytes(self) -> None:
        event = RequestEvent(
            context=EventContext(
                broker_instance_id=BROKER_ID,
                trace_id=TRACE_ID,
                scope=EventScope.workspace(WORKSPACE_ID),
            ),
            phase=RequestPhase.ACCEPTED,
            operation="page.snapshot",
        )
        with tempfile.TemporaryDirectory() as temporary:
            journal = SQLiteJournal.open(
                Path(temporary) / "journal",
                clock=lambda: NOW,
                retention=RetentionPolicy(max_age=timedelta(days=30), max_bytes=350),
            )
            for _ in range(3):
                journal.append(event)
            journal.close()
            records = stored_events(Path(temporary) / "journal")

        summaries = [
            record.event
            for record in records
            if isinstance(record.event, RetentionEvent)
        ]
        self.assertEqual(1, len(summaries))
        self.assertEqual(2, summaries[0].pruned_records)

    def test_failure_adapter_fails_open_append_commit_and_query_deterministically(
        self,
    ) -> None:
        event = RequestEvent(
            context=EventContext(
                broker_instance_id=BROKER_ID,
                trace_id=TRACE_ID,
                scope=EventScope.workspace(WORKSPACE_ID),
            ),
            phase=RequestPhase.ACCEPTED,
            operation="page.snapshot",
        )
        with self.assertRaisesRegex(JournalError, "open"):
            _FailureInjectionJournal.open(FailurePlan(open_on=frozenset({1})))

        append_failure = _FailureInjectionJournal.open(
            FailurePlan(append_on=frozenset({2})), clock=lambda: NOW
        )
        self.assertEqual(1, append_failure.append(event).sequence)
        with self.assertRaisesRegex(JournalError, "append"):
            append_failure.append(event)
        self.assertEqual(
            (1,),
            tuple(
                item.sequence
                for item in append_failure.query(
                    QueryScope.workspace(WORKSPACE_ID), JournalQuery()
                ).records
            ),
        )

        commit_failure = _FailureInjectionJournal.open(
            FailurePlan(commit_on=frozenset({1})), clock=lambda: NOW
        )
        with self.assertRaisesRegex(JournalError, "commit"):
            commit_failure.append(event)
        self.assertEqual(
            (),
            commit_failure.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery()
            ).records,
        )

        query_failure = _FailureInjectionJournal.open(
            FailurePlan(query_on=frozenset({1})), clock=lambda: NOW
        )
        with self.assertRaisesRegex(JournalError, "query"):
            query_failure.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
        self.assertEqual(
            (),
            query_failure.query(
                QueryScope.workspace(WORKSPACE_ID), JournalQuery()
            ).records,
        )

    def test_storage_is_private_and_unsafe_paths_fail_closed(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            directory = root / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)

            paths = (
                directory,
                directory / "operational-journal.sqlite3",
                directory / "operational-journal.sqlite3-wal",
                directory / "operational-journal.sqlite3-shm",
            )
            self.assertEqual(0o700, stat.S_IMODE(paths[0].lstat().st_mode))
            for path in paths[1:]:
                with self.subTest(path=path.name):
                    self.assertTrue(path.exists())
                    self.assertEqual(0o600, stat.S_IMODE(path.lstat().st_mode))
            journal.close()

            directory.chmod(0o755)
            with self.assertRaises(JournalError):
                SQLiteJournal.open(directory, clock=lambda: NOW)
            self.assertEqual(0o755, stat.S_IMODE(directory.lstat().st_mode))

            directory.chmod(0o700)
            database = directory / "operational-journal.sqlite3"
            database.chmod(0o644)
            with self.assertRaises(JournalError):
                SQLiteJournal.open(directory, clock=lambda: NOW)
            database.chmod(0o600)

            unsafe_wal = directory / "operational-journal.sqlite3-wal"
            unsafe_wal.write_bytes(b"unsafe")
            unsafe_wal.chmod(0o644)
            with self.assertRaises(JournalError):
                SQLiteJournal.open(directory, clock=lambda: NOW)
            unsafe_wal.unlink()

            with (
                mock.patch("betake.journal.os.geteuid", return_value=os.geteuid() + 1),
                self.assertRaises(JournalError),
            ):
                SQLiteJournal.open(directory, clock=lambda: NOW)

            database.unlink()
            target = root / "target.sqlite3"
            target.write_bytes(b"not a database")
            database.symlink_to(target)
            with self.assertRaises(JournalError):
                SQLiteJournal.open(directory, clock=lambda: NOW)

    def test_corruption_and_unsupported_schema_fail_before_use(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            unsupported = root / "unsupported"
            journal = SQLiteJournal.open(unsupported, clock=lambda: NOW)
            journal.close()
            database = unsupported / "operational-journal.sqlite3"
            connection = sqlite3.connect(database)
            connection.execute("UPDATE journal_metadata SET schema_version = 99")
            connection.commit()
            connection.close()
            with self.assertRaisesRegex(JournalError, "schema version"):
                SQLiteJournal.open(unsupported, clock=lambda: NOW)

            malformed = root / "malformed"
            malformed.mkdir(mode=0o700)
            malformed_database = malformed / "operational-journal.sqlite3"
            malformed_database.write_bytes(b"")
            malformed_database.chmod(0o600)
            with self.assertRaisesRegex(JournalError, "schema"):
                SQLiteJournal.open(malformed, clock=lambda: NOW)

            corrupt = root / "corrupt"
            corrupt.mkdir(mode=0o700)
            corrupt_database = corrupt / "operational-journal.sqlite3"
            corrupt_database.write_bytes(b"SQLite format 3\x00" + b"broken" * 20)
            corrupt_database.chmod(0o600)
            with self.assertRaises(JournalError):
                SQLiteJournal.open(corrupt, clock=lambda: NOW)

    def test_records_are_immutable_and_malformed_rows_fail_on_open(self) -> None:
        event = RequestEvent(
            context=EventContext(
                broker_instance_id=BROKER_ID,
                trace_id=TRACE_ID,
                scope=EventScope.workspace(WORKSPACE_ID),
            ),
            phase=RequestPhase.ACCEPTED,
            operation="page.snapshot",
        )
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            journal.append(event)
            journal.close()
            database = directory / "operational-journal.sqlite3"

            connection = sqlite3.connect(database)
            with self.assertRaisesRegex(sqlite3.DatabaseError, "immutable"):
                connection.execute(
                    "UPDATE journal_events SET event_type = 'request.queued'"
                )
            connection.rollback()
            connection.execute("DROP TRIGGER journal_events_immutable")
            connection.commit()
            connection.close()

            with self.assertRaisesRegex(JournalError, "schema"):
                SQLiteJournal.open(directory, clock=lambda: NOW)

            malformed_directory = Path(temporary) / "malformed-row"
            journal = SQLiteJournal.open(malformed_directory, clock=lambda: NOW)
            journal.append(event)
            journal.close()
            malformed_database = malformed_directory / "operational-journal.sqlite3"
            connection = sqlite3.connect(malformed_database)
            connection.execute("DROP TRIGGER journal_events_immutable")
            connection.execute("UPDATE journal_events SET event_type = 'unknown'")
            connection.execute(
                """
                CREATE TRIGGER journal_events_immutable
                BEFORE UPDATE ON journal_events
                BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END
                """
            )
            connection.commit()
            connection.close()

            with self.assertRaisesRegex(JournalError, "malformed"):
                SQLiteJournal.open(malformed_directory, clock=lambda: NOW)

    def test_sqlite_uses_wal_and_full_synchronous_durability(self) -> None:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary) / "journal"
            journal = SQLiteJournal.open(directory, clock=lambda: NOW)
            journal.close()

            connection = sqlite3.connect(directory / "operational-journal.sqlite3")
            journal_mode = connection.execute("PRAGMA journal_mode").fetchone()[0]
            synchronous = connection.execute("PRAGMA synchronous").fetchone()[0]
            connection.close()

        self.assertEqual("wal", journal_mode)
        self.assertEqual(2, synchronous)


if __name__ == "__main__":
    unittest.main()
