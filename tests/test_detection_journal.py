from __future__ import annotations

import sqlite3
import tempfile
import unittest
from datetime import UTC, datetime, timedelta
from pathlib import Path
from typing import cast
from uuid import UUID

from betake.driver import BrowserMode, LaunchConfiguration
from betake.journal import (
    CONSUMER_SCHEMA_VERSION,
    SCHEMA_VERSION,
    USAGE_SCHEMA_VERSION,
    CommittedEvent,
    EventContext,
    EventOutcome,
    EventScope,
    JournalQuery,
    JournalValidationError,
    LaunchEvent,
    PacingRow,
    PageLoadEvent,
    PageLoadReport,
    QueryScope,
    RequestEvent,
    RequestPhase,
    RequestUsage,
    RetentionPolicy,
    SQLiteJournal,
    UsageCount,
    UsageReport,
    UsageSection,
    UsageTable,
    project_record,
    project_report,
)
from betake.page_classifier import ChallengeOutcome, PageClass
from betake.site_pacing import SiteBreaker
from tests.journal_schema_support import (
    as_read_back,
    drop_usage_schema,
    restore_site_column,
)

BROKER_ID = UUID("11111111-1111-4111-8111-111111111111")
TRACE_ID = UUID("22222222-2222-4222-8222-222222222222")
WORKSPACE_ID = "detection-session"
NOW = datetime(2026, 1, 20, 12, 0, 0, tzinfo=UTC)
CONTEXT = EventContext(
    BROKER_ID, EventScope.workspace(WORKSPACE_ID), browser_generation=2
)
HEADED = LaunchConfiguration(BrowserMode.HEADED, "build-1", ("a@1",), "0" * 16)
HEADLESS = LaunchConfiguration(BrowserMode.HEADLESS, "build-1", ("a@1",), "0" * 16)


RULE_FOR_CLASS = {
    PageClass.CHALLENGE: "cloudflare_challenge_title",
    PageClass.BLOCKED: "cloudflare_blocked_text",
    PageClass.CONSENT: "google_consent_url",
    PageClass.VERIFICATION: "account_verification_url",
    PageClass.ERROR: "http_403_title",
}


def load(
    site: str,
    page_class: PageClass = PageClass.OK,
    *,
    launch: LaunchConfiguration = HEADED,
    status: int | None = 200,
) -> PageLoadEvent:
    matched = page_class not in (PageClass.OK, PageClass.UNCLASSIFIED)
    return PageLoadEvent(
        CONTEXT,
        site,
        page_class,
        "cloudflare" if matched else None,
        RULE_FOR_CLASS.get(page_class),
        status,
        launch_config=launch.config_id,
    )


def challenge_load(outcome: ChallengeOutcome) -> PageLoadEvent:
    return PageLoadEvent(
        CONTEXT,
        "example.com",
        PageClass.CHALLENGE,
        "cloudflare",
        "cloudflare_challenge_title",
        403,
        launch_config=HEADED.config_id,
        challenge_outcome=outcome,
    )


class Clock:
    def __init__(self, now: datetime) -> None:
        self.now = now

    def __call__(self) -> datetime:
        return self.now


def write_version_four_journal(directory: Path, clock: Clock) -> CommittedEvent:
    journal = SQLiteJournal.open(directory, clock=clock)
    old = journal.append(
        RequestEvent(
            EventContext(BROKER_ID, EventScope.workspace(WORKSPACE_ID), TRACE_ID),
            RequestPhase.ACCEPTED,
            "page.snapshot",
        )
    )
    journal.close()
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.execute("DROP TRIGGER journal_events_immutable")
    drop_usage_schema(connection)
    for column in (
        "challenge_outcome",
        "site",
        "page_class",
        "vendor",
        "rule",
        "http_status",
        "page_flags",
        "launch_config",
        "browser_mode",
        "browser_build",
        "addons",
        "identity_digest",
    ):
        connection.execute(f"ALTER TABLE journal_events DROP COLUMN {column}")
    connection.execute("DROP TABLE page_load_daily")
    connection.execute("DROP TABLE launch_configurations")
    connection.execute("DROP TABLE site_breaker")
    connection.execute("DROP TABLE pacing_wait_daily")
    connection.execute(
        "UPDATE journal_metadata SET schema_version = 4 WHERE singleton = 1"
    )
    connection.execute(
        "CREATE TRIGGER journal_events_immutable "
        "BEFORE UPDATE ON journal_events "
        "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
    )
    connection.commit()
    connection.close()
    return old


def write_version_five_journal(directory: Path, clock: Clock) -> CommittedEvent:
    journal = SQLiteJournal.open(directory, clock=clock)
    old = journal.append(load("example.com", PageClass.CHALLENGE, status=403))
    journal.close()
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.execute("DROP TRIGGER journal_events_immutable")
    drop_usage_schema(connection, {old.sequence: "example.com"})
    connection.execute("ALTER TABLE journal_events DROP COLUMN challenge_outcome")
    connection.execute(
        "CREATE TRIGGER journal_events_immutable "
        "BEFORE UPDATE ON journal_events "
        "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
    )
    connection.execute("DROP TABLE site_breaker")
    connection.execute("DROP TABLE pacing_wait_daily")
    connection.execute(
        "UPDATE journal_metadata SET schema_version = 5 WHERE singleton = 1"
    )
    connection.commit()
    connection.close()
    return old


def write_version_six_journal(directory: Path, clock: Clock) -> CommittedEvent:
    journal = SQLiteJournal.open(directory, clock=clock)
    old = journal.append(load("example.com", PageClass.CHALLENGE, status=403))
    journal.close()
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.execute("DROP TRIGGER journal_events_immutable")
    drop_usage_schema(connection, {old.sequence: "example.com"})
    connection.execute("ALTER TABLE journal_events DROP COLUMN challenge_outcome")
    connection.execute(
        "CREATE TRIGGER journal_events_immutable "
        "BEFORE UPDATE ON journal_events "
        "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
    )
    connection.execute(
        "UPDATE journal_metadata SET schema_version = 6 WHERE singleton = 1"
    )
    connection.commit()
    connection.close()
    return old


def write_version_nine_journal(directory: Path, clock: Clock) -> CommittedEvent:
    journal = SQLiteJournal.open(directory, clock=clock)
    old = journal.append(LaunchEvent(CONTEXT, HEADED))
    journal.close()
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.execute("DROP TABLE launch_configurations")
    connection.execute(
        """
        CREATE TABLE launch_configurations (
            config_id TEXT PRIMARY KEY,
            browser_mode TEXT NOT NULL,
            browser_build TEXT NOT NULL,
            addons TEXT NOT NULL,
            identity_digest TEXT NOT NULL,
            first_seen_us INTEGER NOT NULL
        )
        """
    )
    connection.execute(
        "INSERT INTO launch_configurations VALUES (?, ?, ?, ?, ?, ?)",
        (
            HEADED.config_id,
            HEADED.browser_mode.value,
            HEADED.browser_build,
            ",".join(HEADED.addons),
            HEADED.identity_digest,
            1_700_000_000_000_000,
        ),
    )
    connection.execute(
        "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
        (USAGE_SCHEMA_VERSION,),
    )
    connection.commit()
    connection.close()
    return old


def request(usage: RequestUsage | None) -> RequestEvent:
    return RequestEvent(
        EventContext(BROKER_ID, EventScope.workspace(WORKSPACE_ID), TRACE_ID),
        RequestPhase.TERMINAL,
        "page.open",
        EventOutcome.SUCCEEDED,
        usage=usage,
    )


def write_version_ten_journal(
    directory: Path, clock: Clock, sites: dict[int, str]
) -> tuple[tuple[CommittedEvent, ...], PageLoadReport, UsageReport]:
    journal = SQLiteJournal.open(directory, clock=clock)
    site_count = UsageCount(
        UsageTable.SITES,
        ("mail.example", "page.open", "failed", "queue_timeout"),
        "0.1.0",
        "0123456789abcdef",
    )
    records = (
        journal.append(LaunchEvent(CONTEXT, HEADED)),
        journal.append(load("example.com", PageClass.CHALLENGE, status=403)),
        journal.append(load("other.org")),
        journal.append(request(RequestUsage(tab="t1")), usage=(site_count,)),
        journal.append(request(None), usage=(site_count,)),
    )
    journal.record_pacing_wait("example.com", 1_500)
    page_loads = journal.page_load_report(1, split_by_launch=True)
    usage = journal.usage_report(1)
    journal.close()
    connection = sqlite3.connect(directory / "operational-journal.sqlite3")
    connection.execute("DROP TRIGGER journal_events_immutable")
    restore_site_column(connection, sites)
    connection.execute(
        "CREATE TRIGGER journal_events_immutable "
        "BEFORE UPDATE ON journal_events "
        "BEGIN SELECT RAISE(ABORT, 'journal records are immutable'); END"
    )
    connection.execute(
        "UPDATE journal_metadata SET schema_version = ? WHERE singleton = 1",
        (CONSUMER_SCHEMA_VERSION,),
    )
    connection.commit()
    connection.close()
    return records, page_loads, usage


def rollups(database: Path) -> dict[str, list[tuple[object, ...]]]:
    connection = sqlite3.connect(database)
    try:
        return {
            table: sorted(connection.execute(f"SELECT * FROM {table}").fetchall())
            for table in (
                "launch_configurations",
                "page_load_daily",
                "pacing_wait_daily",
                UsageTable.SITES,
            )
        }
    finally:
        connection.close()


def stored_rows(database: Path) -> list[dict[str, object]]:
    connection = sqlite3.connect(database)
    connection.row_factory = sqlite3.Row
    try:
        return [
            dict(row)
            for row in connection.execute(
                "SELECT * FROM journal_events ORDER BY sequence"
            )
        ]
    finally:
        connection.close()


def stored_schema_objects(database: Path) -> list[tuple[str, str]]:
    connection = sqlite3.connect(database)
    try:
        return connection.execute(
            "SELECT type, name FROM sqlite_master "
            "WHERE tbl_name = 'journal_events' ORDER BY type, name"
        ).fetchall()
    finally:
        connection.close()


class PageLoadJournalTests(unittest.TestCase):
    def setUp(self) -> None:
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name) / "journal"
        self.clock = Clock(NOW)

    def open(self, retention: RetentionPolicy | None = None) -> SQLiteJournal:
        journal = SQLiteJournal.open(
            self.directory, clock=self.clock, retention=retention
        )
        self.addCleanup(journal.close)
        return journal

    def test_page_loads_read_back_with_their_context_but_not_their_site(
        self,
    ) -> None:
        journal = self.open()
        event = PageLoadEvent(
            CONTEXT,
            "example.co.uk",
            PageClass.BLOCKED,
            "akamai",
            "akamai_access_denied_title",
            403,
            launch_config=HEADED.config_id,
        )
        committed = journal.append(event)
        page = journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
        self.assertEqual((as_read_back(committed),), page.records)
        self.assertIsNone(cast("PageLoadEvent", page.records[0].event).site)

    def test_a_page_load_without_its_site_is_not_recorded(self) -> None:
        journal = self.open()
        with self.assertRaises(JournalValidationError):
            journal.append(PageLoadEvent(CONTEXT, None, PageClass.OK))
        self.assertEqual(
            (),
            journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery()).records,
        )

    def test_an_unconfirmed_suspect_round_trips_as_a_flag_on_an_ok_load(
        self,
    ) -> None:
        journal = self.open()
        event = PageLoadEvent(
            CONTEXT,
            "example.com",
            PageClass.OK,
            http_status=200,
            flags=("cloudflare_blocked_text", "captcha_badge_or_form"),
            launch_config=HEADED.config_id,
        )
        committed = journal.append(event)
        page = journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
        self.assertEqual(as_read_back(committed), page.records[0])

    def test_matched_classes_require_a_vendor_and_declared_rule(self) -> None:
        with self.assertRaises(JournalValidationError):
            PageLoadEvent(CONTEXT, "example.com", PageClass.CHALLENGE)
        with self.assertRaises(JournalValidationError):
            PageLoadEvent(
                CONTEXT, "example.com", PageClass.CHALLENGE, "cloudflare", "invented"
            )
        with self.assertRaises(JournalValidationError):
            PageLoadEvent(
                CONTEXT, "example.com", PageClass.OK, "cloudflare", "invented"
            )

    def test_site_status_and_flags_are_validated(self) -> None:
        for arguments in (
            {"site": ""},
            {"site": "has space.com"},
            {"site": "x" * 300},
            {"site": "example.com", "http_status": 99},
            {"site": "example.com", "flags": ("invented",)},
            {"site": "example.com", "launch_config": "not-an-id"},
        ):
            with (
                self.subTest(arguments=arguments),
                self.assertRaises(JournalValidationError),
            ):
                PageLoadEvent(CONTEXT, page_class=PageClass.OK, **arguments)  # pyright: ignore[reportArgumentType]

    def test_exported_records_omit_the_domain(self) -> None:
        journal = self.open()
        journal.append(load("secret-domain.example"))
        record = journal.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records[0]
        document = project_record(record)
        self.assertNotIn("site", document)
        self.assertNotIn("secret-domain.example", repr(document))
        self.assertEqual("page.load", document["event_type"])
        self.assertEqual("ok", document["page_class"])

    def test_launch_events_round_trip_and_register_the_configuration(self) -> None:
        journal = self.open()
        committed = journal.append(LaunchEvent(CONTEXT, HEADLESS))
        page = journal.query(QueryScope.workspace(WORKSPACE_ID), JournalQuery())
        self.assertEqual((committed,), page.records)
        journal.append(load("example.com", launch=HEADLESS))
        report = journal.page_load_report(1, split_by_launch=True)
        self.assertEqual((HEADLESS,), report.launches)

    def test_launch_events_reject_a_malformed_digest(self) -> None:
        with self.assertRaises(JournalValidationError):
            LaunchEvent(
                CONTEXT, LaunchConfiguration(BrowserMode.HEADED, "b", (), "short")
            )

    def test_launch_configuration_id_ignores_nothing_that_distinguishes_runs(
        self,
    ) -> None:
        self.assertNotEqual(HEADED.config_id, HEADLESS.config_id)
        self.assertNotEqual(
            HEADED.config_id,
            LaunchConfiguration(
                BrowserMode.HEADED, "build-2", ("a@1",), "0" * 16
            ).config_id,
        )
        self.assertNotEqual(
            HEADED.config_id,
            LaunchConfiguration(
                BrowserMode.HEADED, "build-1", ("a@2",), "0" * 16
            ).config_id,
        )
        self.assertNotEqual(
            HEADED.config_id,
            LaunchConfiguration(
                BrowserMode.HEADED, "build-1", ("a@1",), "1" * 16
            ).config_id,
        )

    def test_aggregates_count_by_day_site_class_vendor_and_launch(self) -> None:
        journal = self.open()
        journal.append(load("example.com"))
        journal.append(load("example.com"))
        journal.append(load("example.com", PageClass.CHALLENGE, status=403))
        journal.append(load("example.com", launch=HEADLESS))
        self.clock.now = NOW + timedelta(days=1)
        journal.append(load("example.com"))
        journal.close()
        rows = sqlite3.connect(self.directory / "operational-journal.sqlite3").execute(
            "SELECT day, site, page_class, vendor, launch_config, loads "
            "FROM page_load_daily ORDER BY day, page_class, launch_config"
        )
        self.assertCountEqual(
            [
                (
                    "2026-01-20",
                    "example.com",
                    "challenge",
                    "cloudflare",
                    HEADED.config_id,
                    1,
                ),
                ("2026-01-20", "example.com", "ok", "", HEADED.config_id, 2),
                ("2026-01-20", "example.com", "ok", "", HEADLESS.config_id, 1),
                ("2026-01-21", "example.com", "ok", "", HEADED.config_id, 1),
            ],
            rows.fetchall(),
        )

    def test_pruning_events_leaves_the_aggregates_intact(self) -> None:
        journal = self.open(RetentionPolicy(max_age=timedelta(days=1)))
        journal.append(load("example.com", PageClass.BLOCKED, status=403))
        journal.append(load("example.com"))
        self.clock.now = NOW + timedelta(days=5)
        kept = journal.append(load("other.org"))
        retained = journal.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records
        self.assertEqual(
            [as_read_back(kept)],
            [record for record in retained if isinstance(record.event, PageLoadEvent)],
        )
        report = journal.page_load_report(30)
        self.assertEqual(
            {"example.com": 2, "other.org": 1},
            {row.site: row.loads for row in report.rows},
        )

    def test_size_pruning_leaves_the_aggregates_intact(self) -> None:
        journal = self.open(RetentionPolicy(max_bytes=700))
        for _ in range(8):
            journal.append(load("example.com"))
        retained = journal.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records
        self.assertLess(
            len(
                [
                    record
                    for record in retained
                    if isinstance(record.event, PageLoadEvent)
                ]
            ),
            8,
        )
        self.assertEqual(8, journal.page_load_report(1).rows[0].loads)

    def test_report_sorts_by_non_ok_rate_then_volume(self) -> None:
        journal = self.open()
        for _ in range(8):
            journal.append(load("quiet.com"))
        journal.append(load("half.com"))
        journal.append(load("half.com", PageClass.CHALLENGE, status=403))
        journal.append(load("all.com", PageClass.CONSENT))
        journal.append(load("unknown.com", PageClass.UNCLASSIFIED, status=None))
        report = journal.page_load_report(1)
        self.assertEqual(
            ["all.com", "half.com", "quiet.com", "unknown.com"],
            [row.site for row in report.rows],
        )
        half = report.rows[1]
        self.assertEqual(0.5, half.non_ok_rate)
        self.assertEqual({"cloudflare": 1}, half.vendors)
        self.assertEqual(1, half.classes[PageClass.CHALLENGE])

    def test_report_period_excludes_older_days_and_splits_by_launch(self) -> None:
        journal = self.open()
        journal.append(load("example.com", PageClass.BLOCKED, status=403))
        self.clock.now = NOW + timedelta(days=10)
        journal.append(load("example.com", launch=HEADLESS))
        journal.append(load("example.com", launch=HEADED))
        recent = journal.page_load_report(3)
        self.assertEqual(2, recent.rows[0].loads)
        split = journal.page_load_report(30, split_by_launch=True)
        self.assertEqual(
            {HEADED.config_id: 2, HEADLESS.config_id: 1},
            {row.launch_config: row.loads for row in split.rows},
        )

    def test_report_period_is_bounded(self) -> None:
        journal = self.open()
        for days in (0, -1, 100_000):
            with self.subTest(days=days), self.assertRaises(JournalValidationError):
                journal.page_load_report(days)

    def test_version_four_journal_is_migrated_in_place(self) -> None:
        old = write_version_four_journal(self.directory, self.clock)
        database = self.directory / "operational-journal.sqlite3"

        migrated = SQLiteJournal.open(self.directory, clock=self.clock)
        self.addCleanup(migrated.close)
        retained = migrated.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records
        self.assertEqual((old,), retained)
        migrated.append(load("example.com", PageClass.CHALLENGE, status=403))
        self.assertEqual(1, migrated.page_load_report(1).rows[0].loads)
        migrated.close()
        version = (
            sqlite3.connect(database)
            .execute("SELECT schema_version FROM journal_metadata")
            .fetchone()[0]
        )
        self.assertEqual(SCHEMA_VERSION, version)

    def test_version_five_journal_is_migrated_in_place(self) -> None:
        old = write_version_five_journal(self.directory, self.clock)
        database = self.directory / "operational-journal.sqlite3"

        migrated = SQLiteJournal.open(self.directory, clock=self.clock)
        self.addCleanup(migrated.close)
        retained = migrated.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records
        self.assertEqual((as_read_back(old),), retained)
        self.assertEqual({}, migrated.breaker_states())
        migrated.save_breaker("example.com", SiteBreaker(1, 1_800_000_600))
        self.assertEqual(1, migrated.page_load_report(1).rows[0].loads)
        migrated.close()
        version = (
            sqlite3.connect(database)
            .execute("SELECT schema_version FROM journal_metadata")
            .fetchone()[0]
        )
        self.assertEqual(SCHEMA_VERSION, version)

    def test_version_six_journal_is_migrated_in_place(self) -> None:
        old = write_version_six_journal(self.directory, self.clock)
        database = self.directory / "operational-journal.sqlite3"

        migrated = SQLiteJournal.open(self.directory, clock=self.clock)
        self.addCleanup(migrated.close)
        migrated.save_breaker("example.com", SiteBreaker(1, 1_800_000_600))
        migrated.append(challenge_load(ChallengeOutcome.CLEARED_BY_CLICK))
        retained = tuple(
            reversed(
                migrated.query(
                    QueryScope.workspace(WORKSPACE_ID), JournalQuery()
                ).records
            )
        )
        self.assertEqual(as_read_back(old), retained[0])
        self.assertIsNone(cast("PageLoadEvent", retained[0].event).challenge_outcome)
        self.assertEqual(
            ChallengeOutcome.CLEARED_BY_CLICK,
            cast("PageLoadEvent", retained[1].event).challenge_outcome,
        )
        self.assertEqual(
            {"example.com": SiteBreaker(1, 1_800_000_600)}, migrated.breaker_states()
        )
        migrated.close()
        version = (
            sqlite3.connect(database)
            .execute("SELECT schema_version FROM journal_metadata")
            .fetchone()[0]
        )
        self.assertEqual(SCHEMA_VERSION, version)

    def test_version_nine_journal_stops_collecting_first_seen(self) -> None:
        old = write_version_nine_journal(self.directory, self.clock)
        database = self.directory / "operational-journal.sqlite3"

        migrated = SQLiteJournal.open(self.directory, clock=self.clock)
        self.addCleanup(migrated.close)
        migrated.append(LaunchEvent(CONTEXT, HEADLESS))
        migrated.append(load("example.com", launch=HEADED))
        migrated.append(load("example.com", launch=HEADLESS))
        retained = migrated.query(
            QueryScope.workspace(WORKSPACE_ID), JournalQuery()
        ).records
        report = migrated.page_load_report(1, split_by_launch=True)
        migrated.close()
        connection = sqlite3.connect(database)
        version = connection.execute(
            "SELECT schema_version FROM journal_metadata"
        ).fetchone()[0]
        columns = tuple(
            row[1]
            for row in connection.execute("PRAGMA table_info(launch_configurations)")
        )
        connection.close()
        self.assertEqual(old, retained[-1])
        self.assertEqual({HEADED, HEADLESS}, set(report.launches))
        self.assertEqual(SCHEMA_VERSION, version)
        self.assertNotIn("first_seen_us", columns)

    def test_version_ten_journal_stops_collecting_the_event_site(self) -> None:
        sites = {2: "example.com", 3: "other.org", 4: "mail.example", 5: "mail.example"}
        current = SQLiteJournal.open(self.directory, clock=self.clock)
        current.close()
        database = self.directory / "operational-journal.sqlite3"
        current_objects = stored_schema_objects(database)
        for path in self.directory.iterdir():
            path.unlink()
        written, page_loads, usage = write_version_ten_journal(
            self.directory, self.clock, sites
        )
        before = stored_rows(database)
        before_rollups = rollups(database)

        migrated = SQLiteJournal.open(self.directory, clock=self.clock)
        self.addCleanup(migrated.close)
        retained = tuple(
            reversed(
                migrated.query(
                    QueryScope.workspace(WORKSPACE_ID), JournalQuery()
                ).records
            )
        )
        migrated_page_loads = migrated.page_load_report(1, split_by_launch=True)
        migrated_usage = migrated.usage_report(1)
        migrated_rollups = rollups(database)
        appended = migrated.append(load("example.com"))
        migrated.close()
        after = stored_rows(database)
        connection = sqlite3.connect(database)
        version = connection.execute(
            "SELECT schema_version FROM journal_metadata"
        ).fetchone()[0]
        with self.assertRaises(sqlite3.IntegrityError):
            connection.execute("UPDATE journal_events SET record_bytes = 0")
        connection.close()

        self.assertEqual(SCHEMA_VERSION, version)
        self.assertEqual(sites, {row["sequence"]: row["site"] for row in before[1:]})
        self.assertNotIn("site", after[0])
        self.assertEqual(
            [
                {
                    **{key: value for key, value in row.items() if key != "site"},
                    "record_bytes": cast("int", row["record_bytes"])
                    - len(cast("str | None", row["site"]) or ""),
                }
                for row in before
            ],
            after[:-1],
        )
        self.assertEqual(current_objects, stored_schema_objects(database))
        self.assertEqual(before_rollups, migrated_rollups)
        self.assertEqual(page_loads, migrated_page_loads)
        self.assertEqual(usage, migrated_usage)
        self.assertEqual(
            (*(as_read_back(record) for record in written[:4]), written[4]),
            retained,
        )
        self.assertEqual(
            {("example.com", 1), ("other.org", 1)},
            {(row.site, row.loads) for row in migrated_page_loads.rows},
        )
        self.assertEqual(
            (PacingRow("example.com", 1, 1_500),), migrated_page_loads.pacing
        )
        self.assertEqual(
            {"mail.example"},
            {row["site"] for row in migrated_usage.sections[UsageSection.SITES]},
        )
        self.assertEqual(len(written) + 1, appended.sequence)

    def test_each_challenge_outcome_round_trips(self) -> None:
        journal = self.open()
        committed = [
            journal.append(challenge_load(outcome)) for outcome in ChallengeOutcome
        ]

        records = tuple(
            reversed(
                journal.query(
                    QueryScope.workspace(WORKSPACE_ID), JournalQuery()
                ).records
            )
        )

        self.assertEqual(tuple(as_read_back(record) for record in committed), records)
        self.assertEqual(
            [outcome.value for outcome in ChallengeOutcome],
            [project_record(record)["challenge_outcome"] for record in records],
        )

    def test_only_challenge_page_loads_carry_an_outcome(self) -> None:
        with self.assertRaises(JournalValidationError):
            PageLoadEvent(
                CONTEXT,
                "example.com",
                PageClass.BLOCKED,
                "cloudflare",
                "cloudflare_blocked_text",
                challenge_outcome=ChallengeOutcome.UNRESOLVED,
            )
        with self.assertRaises(JournalValidationError):
            PageLoadEvent(
                CONTEXT,
                "example.com",
                PageClass.CHALLENGE,
                "cloudflare",
                "cloudflare_challenge_title",
                challenge_outcome=cast("ChallengeOutcome", "unresolved"),
            )

    def test_breaker_state_survives_reopening_the_journal(self) -> None:
        journal = self.open()
        journal.save_breaker("example.com", SiteBreaker(1, 1_800_000_600))
        journal.save_breaker("example.com", SiteBreaker(2, 1_800_001_800))
        journal.save_breaker("example.org", SiteBreaker(1, 1_800_000_900))
        journal.close()

        reopened = self.open()

        self.assertEqual(
            {
                "example.com": SiteBreaker(2, 1_800_001_800),
                "example.org": SiteBreaker(1, 1_800_000_900),
            },
            reopened.breaker_states(),
        )

    def test_breaker_state_outlives_journal_retention(self) -> None:
        journal = self.open()
        journal.save_breaker("example.com", SiteBreaker(1, 1_800_000_600))
        journal.append(load("example.com"))
        self.clock.now = NOW + timedelta(days=90)
        journal.append(load("example.com"))

        self.assertEqual(1, len(journal.breaker_states()))

    def test_report_totals_pacing_waits_per_site_within_the_period(self) -> None:
        journal = self.open()
        journal.record_pacing_wait("slow.com", 2_000)
        journal.record_pacing_wait("slow.com", 1_500)
        journal.record_pacing_wait("brief.com", 100)
        self.clock.now = NOW + timedelta(days=10)
        journal.record_pacing_wait("brief.com", 50)

        recent = journal.page_load_report(3)
        self.assertEqual([PacingRow("brief.com", 1, 50)], list(recent.pacing))
        wide = journal.page_load_report(30)
        self.assertEqual(
            [PacingRow("slow.com", 2, 3_500), PacingRow("brief.com", 2, 150)],
            list(wide.pacing),
        )
        self.assertEqual(
            [
                {"site": "slow.com", "waits": 2, "wait_ms": 3_500},
                {"site": "brief.com", "waits": 2, "wait_ms": 150},
            ],
            project_report(wide)["pacing"],
        )


if __name__ == "__main__":
    unittest.main()
