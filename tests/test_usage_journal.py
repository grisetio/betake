from __future__ import annotations

import sqlite3
import tempfile
import unittest
from collections.abc import Callable
from datetime import timedelta
from pathlib import Path
from uuid import UUID

from betake.driver import BrowserMode, LaunchConfiguration
from betake.journal import (
    _JOURNAL_COLUMNS,
    _USAGE_COLUMNS,
    EXPORTABLE_KINDS,
    JOURNAL_CONSUMERS,
    JOURNAL_EXPORT,
    SCHEMA_VERSION,
    SELF_MANAGED_SCHEMA_VERSION,
    SHOWN_IN_LOGS,
    USAGE_FIELDS,
    USAGE_TABLES,
    VALUE_CHECKS,
    CountBucket,
    EventContext,
    EventOutcome,
    EventScope,
    Export,
    GapBucket,
    JournalError,
    JournalQuery,
    JournalValidationError,
    LaunchEvent,
    PageLoadEvent,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RequestUsage,
    ResultFlag,
    RetentionPolicy,
    RollupColumn,
    RollupTable,
    SQLiteJournal,
    UsageCount,
    UsageTable,
    ValueKind,
)
from betake.page_classifier import PageClass
from betake.protocol import ProtocolViolation
from betake.protocol.handshake import Handshake
from tests.journal_schema_support import drop_usage_schema
from tests.usage_replay import (
    REPLAY_SESSION,
    REPLAY_START,
    REPLAY_TAB,
    REPLAY_VERSION,
    ReplayClock,
    rendered_report,
    replay,
)

PAGE_TEXT = "Re: invoice for March, 3 unread"
URL = "https://mail.example/inbox/42?q=secret"
QUERY = "?q=secret&token=abc"
CONTENT = (PAGE_TEXT, URL, QUERY)
ROLLUP_TABLES = (
    "launch_configurations",
    "page_load_daily",
    "pacing_wait_daily",
    *USAGE_TABLES,
)
CONTEXT = EventContext(
    UUID("11111111-1111-4111-8111-111111111111"),
    EventScope.workspace("usage-session"),
    UUID("22222222-2222-4222-8222-222222222222"),
)
FIELD_ARGUMENTS: dict[str, Callable[[object], dict[str, object]]] = {
    "usage_tab": lambda value: {"tab": value},
    "ref_origin": lambda value: {"ref_origin": value, "ref_age": 1},
    "ref_age": lambda value: {"ref_origin": "page.read", "ref_age": value},
    "result_flags": lambda value: {"flags": frozenset({value})},
    "late_download_after": lambda value: {"late_download_after": (value,)},
    "hint_tags": lambda value: {"hint": (value,)},
    "hint_followed": lambda value: {"followed_hint": value},
    "gap_ms": lambda value: {"gap_ms": value},
    "stderr_discarded": lambda value: {"stderr_discarded": value},
    "skill_hash": lambda value: {"skill_hash": value},
}
FULL_USAGE = RequestUsage(
    tab="t2",
    ref_origin="page.find_label",
    ref_age=3,
    flags=frozenset({ResultFlag.NO_EFFECT, ResultFlag.LOADING}),
    late_download_after=("page.click", "", "page.click"),
    hint=("confirm_url", "fresh_snapshot"),
    followed_hint=False,
    gap_ms=4_250,
    stderr_discarded=True,
    skill_hash="0123456789abcdef",
)
NOT_EXPORTABLE = (
    "mail.example",
    "203.0.113.7",
    PAGE_TEXT,
    URL,
    QUERY,
    "11111111-1111-4111-8111-111111111111",
    REPLAY_SESSION,
    REPLAY_TAB,
    "t1",
    "2026-11-12T09:00:00Z",
    "09:00",
    1_762_938_000,
    1_762_938_000_000,
)


def terminal(usage: RequestUsage | None) -> RequestEvent:
    return RequestEvent(
        CONTEXT,
        RequestPhase.TERMINAL,
        "page.click",
        outcome=EventOutcome.SUCCEEDED,
        usage=usage,
    )


def rollup_rows(path: Path) -> dict[str, list[tuple[object, ...]]]:
    with sqlite3.connect(path / "operational-journal.sqlite3") as database:
        return {
            table: sorted(database.execute(f"SELECT * FROM {table}").fetchall())
            for table in ROLLUP_TABLES
        }


def stored_schema(path: Path) -> dict[str, set[str]]:
    connection = sqlite3.connect(path)
    try:
        tables = [
            row[0]
            for row in connection.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table'"
            )
        ]
        return {
            table: {row[1] for row in connection.execute(f"PRAGMA table_info({table})")}
            for table in tables
        }
    finally:
        connection.close()


class UsageFieldTests(unittest.TestCase):
    def test_every_usage_field_names_its_consumer_and_has_a_content_case(
        self,
    ) -> None:
        self.assertEqual({field.column for field in USAGE_FIELDS}, set(FIELD_ARGUMENTS))
        self.assertEqual(
            {name for name, _ in _USAGE_COLUMNS},
            {field.column for field in USAGE_FIELDS},
        )
        for field in USAGE_FIELDS:
            self.assertTrue(field.consumer.strip(), field.column)
        for table in USAGE_TABLES.values():
            self.assertTrue(table.consumer.strip(), table.name)

    def test_each_usage_field_rejects_page_content_urls_and_query_strings(
        self,
    ) -> None:
        for column, arguments in FIELD_ARGUMENTS.items():
            for content in CONTENT:
                with (
                    self.subTest(column=column, content=content),
                    self.assertRaises(JournalValidationError),
                ):
                    RequestUsage(**arguments(content))  # pyright: ignore[reportArgumentType]

    def test_site_accepts_only_a_registrable_domain(self) -> None:
        def count(site: str) -> UsageCount:
            return UsageCount(
                UsageTable.SITES,
                (site, "page.open", "succeeded", ""),
                REPLAY_VERSION,
                "0123456789abcdef",
            )

        self.assertEqual("mail.example", count("mail.example").keys[0])
        for site in (
            "mail.example/inbox",
            "mail.example?q=1",
            "Mail.Example",
            "mail example",
            "user@mail.example",
        ):
            with self.subTest(site=site), self.assertRaises(JournalValidationError):
                count(site)

    def test_handshake_rejects_content_in_the_usage_fields(self) -> None:
        hello = {
            "type": "hello",
            "protocol": {"major": 1, "minors": [0]},
            "role": "command",
        }
        parsed = Handshake.parse(
            {**hello, "skill_hash": "0123456789abcdef", "stderr_discarded": True}
        )
        self.assertEqual("0123456789abcdef", parsed.skill_hash)
        self.assertIs(True, parsed.stderr_discarded)
        for field in ("skill_hash", "stderr_discarded"):
            for content in CONTENT:
                with (
                    self.subTest(field=field, content=content),
                    self.assertRaises(ProtocolViolation),
                ):
                    Handshake.parse({**hello, field: content})

    def test_only_terminal_request_events_carry_usage(self) -> None:
        with self.assertRaises(JournalValidationError):
            RequestEvent(CONTEXT, RequestPhase.ACCEPTED, "page.click", usage=FULL_USAGE)

    def test_late_downloads_ride_their_own_field_not_the_result_flags(self) -> None:
        with self.assertRaises(JournalValidationError):
            RequestUsage(flags=frozenset({ResultFlag.LATE_DOWNLOAD}))
        for action in ("click", "mail.example", "page.click,page.read"):
            with self.subTest(action=action), self.assertRaises(JournalValidationError):
                RequestUsage(late_download_after=(action,))
        with tempfile.TemporaryDirectory() as directory:
            journal = SQLiteJournal.open(Path(directory) / "journal")
            try:
                for after in ((), ("",), ("", "page.click")):
                    journal.append(terminal(RequestUsage(late_download_after=after)))
                stored = [
                    record.event.usage  # pyright: ignore[reportAttributeAccessIssue]
                    for record in journal.query(
                        QueryScope.workspace("usage-session"), JournalQuery()
                    ).records
                ]
            finally:
                journal.close()
        self.assertEqual(
            [
                RequestUsage(late_download_after=("", "page.click")),
                RequestUsage(late_download_after=("",)),
                None,
            ],
            stored,
        )

    def test_usage_round_trips_through_the_journal(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            journal = SQLiteJournal.open(Path(directory) / "journal")
            try:
                journal.append(terminal(FULL_USAGE))
                journal.append(terminal(None))
                records = journal.query(
                    QueryScope.workspace("usage-session"), JournalQuery()
                ).records
            finally:
                journal.close()
        self.assertEqual(
            [None, FULL_USAGE],
            [
                record.event.usage
                for record in records
                if isinstance(record.event, RequestEvent)
            ],
        )


class UsageExportTests(unittest.TestCase):
    def test_every_stored_column_is_typed_local_only_or_exportable(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            journal = SQLiteJournal.open(Path(directory) / "journal")
            journal.close()
            schema = stored_schema(
                Path(directory) / "journal" / "operational-journal.sqlite3"
            )
        typed = {table: set(columns) for table, columns in JOURNAL_EXPORT.items()}
        self.assertEqual(typed, schema)
        for table, columns in JOURNAL_EXPORT.items():
            for column, export in columns.items():
                with self.subTest(table=table, column=column):
                    self.assertIs(Export, type(export))

    def test_every_stored_column_names_its_consumer(self) -> None:
        self.assertEqual(
            {table: set(columns) for table, columns in JOURNAL_EXPORT.items()},
            {table: set(columns) for table, columns in JOURNAL_CONSUMERS.items()},
        )
        for table, columns in JOURNAL_CONSUMERS.items():
            for column, consumer in columns.items():
                with self.subTest(table=table, column=column):
                    self.assertTrue(consumer.strip())
                    self.assertFalse(consumer.strip().casefold().startswith("none"))

    def test_only_raw_records_may_be_kept_just_to_show_in_logs(self) -> None:
        for table, columns in JOURNAL_CONSUMERS.items():
            if table == "journal_events":
                continue
            for column, consumer in columns.items():
                with self.subTest(table=table, column=column):
                    self.assertNotEqual(SHOWN_IN_LOGS, consumer)

    def test_an_exportable_rollup_cannot_declare_a_local_only_value(self) -> None:
        self.assertNotIn(ValueKind.SITE, EXPORTABLE_KINDS)
        for table in USAGE_TABLES.values():
            if table.export is Export.EXPORTABLE:
                for column in table.columns:
                    with self.subTest(table=table.name, column=column.name):
                        self.assertIn(column.kind, EXPORTABLE_KINDS)
        with self.assertRaises(ValueError):
            RollupTable(
                UsageTable.FLAGS,
                "a consumer",
                Export.EXPORTABLE,
                (RollupColumn("site", ValueKind.SITE),),
                "commands",
            )

    def test_exportable_values_reject_domains_text_identifiers_and_times(
        self,
    ) -> None:
        for kind in EXPORTABLE_KINDS:
            for value in NOT_EXPORTABLE:
                with self.subTest(kind=kind, value=value):
                    self.assertFalse(VALUE_CHECKS[kind](value))

    def test_a_day_of_exportable_rollups_holds_no_site_tab_session_or_time(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            clock = ReplayClock()
            journal = SQLiteJournal.open(Path(directory) / "journal", clock=clock)
            try:
                replay(journal, clock)
                rollups = journal.exportable_rollups(REPLAY_START.date())
            finally:
                journal.close()
        self.assertEqual(
            {
                table.name
                for table in USAGE_TABLES.values()
                if table.export is Export.EXPORTABLE
            },
            set(rollups),
        )
        self.assertNotIn(UsageTable.SITES.value, rollups)
        values = [
            value for rows in rollups.values() for row in rows for value in row.values()
        ]
        self.assertTrue(values)
        for value in values:
            self.assertNotIn(value, NOT_EXPORTABLE)
            self.assertNotIn("mail.example", str(value))
        self.assertEqual(
            {REPLAY_START.date().isoformat()},
            {row["day"] for rows in rollups.values() for row in rows},
        )

    def test_a_planted_identifying_value_fails_the_export(self) -> None:
        plants = (
            ("betake_version", "'mail.example'"),
            ("flag", f"'{URL}'"),
            ("commands", "1762938000"),
            ("operation", "'click'"),
            ("operation", "'mail.example'"),
        )
        for column, planted in plants:
            with tempfile.TemporaryDirectory() as directory:
                clock = ReplayClock()
                path = Path(directory) / "journal"
                journal = SQLiteJournal.open(path, clock=clock)
                replay(journal, clock)
                journal.close()
                connection = sqlite3.connect(path / "operational-journal.sqlite3")
                connection.execute(
                    f"UPDATE {UsageTable.FLAGS.value} SET {column} = {planted} "
                    f"WHERE flag = '{ResultFlag.LATE_DOWNLOAD.value}'"
                )
                connection.commit()
                connection.close()
                journal = SQLiteJournal.open(path, clock=clock)
                try:
                    with self.subTest(column=column), self.assertRaises(JournalError):
                        journal.exportable_rollups(REPLAY_START.date())
                finally:
                    journal.close()


class UsageRollupTests(unittest.TestCase):
    def test_rollups_survive_the_expiry_of_raw_records(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            clock = ReplayClock()
            path = Path(directory) / "journal"
            retention = RetentionPolicy(max_age=timedelta(days=30))
            journal = SQLiteJournal.open(path, clock=clock, retention=retention)
            replay(journal, clock)
            before = journal.exportable_rollups(REPLAY_START.date())
            report_before = rendered_report(journal)
            journal.close()
            clock.now = REPLAY_START + timedelta(days=31)
            journal = SQLiteJournal.open(path, clock=clock, retention=retention)
            try:
                retained = journal.query(
                    QueryScope.workspace(REPLAY_SESSION), JournalQuery()
                ).records
                after = journal.exportable_rollups(REPLAY_START.date())
                report = journal.usage_report(40)
            finally:
                journal.close()
        self.assertEqual((), retained)
        self.assertEqual(before, after)
        self.assertIn("late download", report_before)
        self.assertTrue(report.sections)
        self.assertTrue(any(rows for rows in report.sections.values()))

    def test_rollups_are_kept_for_years_after_the_raw_records_expire(self) -> None:
        launch = LaunchConfiguration(BrowserMode.HEADED, "build-1", (), "0" * 16)
        with tempfile.TemporaryDirectory() as directory:
            clock = ReplayClock()
            path = Path(directory) / "journal"
            journal = SQLiteJournal.open(path, clock=clock)
            replay(journal, clock)
            journal.append(LaunchEvent(CONTEXT, launch))
            journal.append(
                PageLoadEvent(
                    CONTEXT,
                    "mail.example",
                    PageClass.OK,
                    launch_config=launch.config_id,
                )
            )
            journal.record_pacing_wait("mail.example", 1_500)
            journal.append(
                terminal(None),
                usage=(
                    UsageCount(
                        UsageTable.HANDOFF,
                        (
                            "page.click",
                            GapBucket.UNDER_2M.value,
                            CountBucket.TWO.value,
                        ),
                        REPLAY_VERSION,
                        "0123456789abcdef",
                    ),
                ),
            )
            exported = journal.exportable_rollups(REPLAY_START.date())
            journal.close()
            kept = rollup_rows(path)
            clock.now = REPLAY_START + timedelta(days=5 * 365)
            journal = SQLiteJournal.open(path, clock=clock)
            try:
                journal.append(terminal(None))
                retained = journal.query(
                    QueryScope.workspace("usage-session"), JournalQuery()
                ).records
                exported_later = journal.exportable_rollups(REPLAY_START.date())
            finally:
                journal.close()
            later = rollup_rows(path)
        self.assertEqual([clock.now], [record.timestamp for record in retained])
        self.assertTrue(all(kept.values()), kept)
        self.assertEqual(kept, later)
        self.assertEqual(exported, exported_later)

    def test_replaying_the_461_session_reports_the_loop_and_the_late_download(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory:
            clock = ReplayClock()
            journal = SQLiteJournal.open(Path(directory) / "journal", clock=clock)
            try:
                replay(journal, clock)
                report = rendered_report(journal)
            finally:
                journal.close()
        lines = report.splitlines()
        self.assertEqual("retry loops", lines[0])
        self.assertIn(
            "  action commands failed browser_state_changed 3+ times in a row: 1",
            lines,
        )
        self.assertIn(
            "  action after browser_state_changed: 6-10 tries, "
            "then fill succeeded after snapshot: 1",
            lines,
        )
        self.assertIn("  click: late download: 1", lines)
        self.assertFalse(
            [line for line in lines if line.startswith("  get url: late download")]
        )
        self.assertIn("  click: no effect: 2", lines)
        self.assertIn(
            "  click with a ref from look 2 commands back: "
            "failed browser_state_changed: 1",
            lines,
        )
        self.assertLess(
            lines.index("result flags"),
            lines.index("failures by site (local only)"),
        )


class UsageMigrationTests(unittest.TestCase):
    def test_a_version_eight_journal_gains_the_usage_schema_in_place(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "journal"
            database = path / "operational-journal.sqlite3"
            journal = SQLiteJournal.open(path)
            old = journal.append(terminal(None))
            journal.close()
            connection = sqlite3.connect(database)
            connection.execute("DROP TRIGGER journal_events_immutable")
            drop_usage_schema(connection)
            connection.execute(
                "UPDATE journal_metadata SET schema_version = ?",
                (SELF_MANAGED_SCHEMA_VERSION,),
            )
            connection.execute(
                "CREATE TRIGGER journal_events_immutable "
                "BEFORE UPDATE ON journal_events "
                "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
            )
            connection.commit()
            connection.close()
            migrated = SQLiteJournal.open(path)
            try:
                migrated.append(terminal(FULL_USAGE))
                records = migrated.query(
                    QueryScope.workspace("usage-session"), JournalQuery()
                ).records
            finally:
                migrated.close()
            connection = sqlite3.connect(database)
            version = connection.execute(
                "SELECT schema_version FROM journal_metadata"
            ).fetchone()[0]
            columns = tuple(
                row[1]
                for row in connection.execute("PRAGMA table_info(journal_events)")
            )
            connection.close()
            schema = stored_schema(database)
        self.assertEqual(SCHEMA_VERSION, version)
        self.assertEqual(_JOURNAL_COLUMNS, columns)
        self.assertEqual(
            {table: set(columns) for table, columns in JOURNAL_EXPORT.items()},
            schema,
        )
        self.assertEqual(old, records[-1])
        self.assertEqual(FULL_USAGE, records[0].event.usage)  # pyright: ignore[reportAttributeAccessIssue]


if __name__ == "__main__":
    unittest.main()
