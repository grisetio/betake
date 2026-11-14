from __future__ import annotations

import io
import sqlite3
import stat
import tempfile
import unittest
import uuid
from collections.abc import Mapping, Sequence
from dataclasses import dataclass
from datetime import UTC, date, datetime, time, timedelta
from pathlib import Path
from typing import Final
from unittest import mock

from betake.journal import (
    USAGE_TABLES,
    Answer,
    CountBucket,
    EventContext,
    EventOutcome,
    EventScope,
    Export,
    GapBucket,
    RequestEvent,
    RequestPhase,
    ResultFlag,
    SQLiteJournal,
    UsageCount,
    UsageTable,
    ValueKind,
)
from betake.registry import CommandKind
from tests.usage_uniqueness import (
    DOMAINS,
    EXPORTED,
    JOURNAL_FILE,
    Analysis,
    Released,
    analyse,
    key_columns,
    main,
    read_days,
)

FIRST_MONDAY: Final[date] = date(2026, 10, 19)
EXPIRED_MONDAY: Final[date] = date(2026, 8, 3)
SIDECARS: Final[frozenset[str]] = frozenset(
    {f"{JOURNAL_FILE}-wal", f"{JOURNAL_FILE}-shm"}
)
TWO_WEEKS: Final[tuple[date, ...]] = tuple(
    FIRST_MONDAY + timedelta(days=offset) for offset in range(14)
)
VERSION: Final[str] = "0.1.0"
SKILL: Final[str] = "0123456789abcdef"
EDITED_SKILL: Final[str] = "fedcba9876543210"
RELEASED: Final[Released] = Released(frozenset({VERSION}), frozenset({SKILL}))
SAMPLES: Final[Mapping[ValueKind, str]] = {
    ValueKind.OPERATION: "page.read",
    ValueKind.ERROR_CODE: "",
    ValueKind.OUTCOME: EventOutcome.SUCCEEDED.value,
    ValueKind.COMMAND_KIND: CommandKind.OBSERVATION.value,
    ValueKind.RESULT_FLAG: ResultFlag.NO_EFFECT.value,
    ValueKind.GAP_BUCKET: GapBucket.UNDER_1S.value,
    ValueKind.COUNT_BUCKET: CountBucket.ONE.value,
    ValueKind.ANSWER: Answer.YES.value,
}


@dataclass(frozen=True, slots=True)
class Tally:
    count: UsageCount
    times: int = 1


def usage(table: UsageTable, skill: str = SKILL, **values: str) -> UsageCount:
    return UsageCount(
        table,
        tuple(
            values.get(column.name, SAMPLES[column.kind])
            for column in USAGE_TABLES[table].keys
        ),
        VERSION,
        skill,
    )


def every_table() -> list[Tally]:
    return [Tally(usage(table.name)) for table in EXPORTED]


def write_journal(directory: Path, days: Mapping[date, Sequence[Tally]]) -> Path:
    path = directory / "journal"
    now = datetime.combine(min(days), time(12), tzinfo=UTC)
    journal = SQLiteJournal.open(path, clock=lambda: now)
    try:
        for day, tallies in days.items():
            now = datetime.combine(day, time(12), tzinfo=UTC)
            for tally in tallies:
                for _ in range(tally.times):
                    journal.append(
                        RequestEvent(
                            EventContext(
                                uuid.UUID(int=1),
                                EventScope.workspace("synthetic"),
                                uuid.uuid4(),
                            ),
                            RequestPhase.TERMINAL,
                            "page.read",
                            outcome=EventOutcome.SUCCEEDED,
                        ),
                        usage=(tally.count,),
                    )
    finally:
        journal.close()
    return path


def analysed(
    days: Mapping[date, Sequence[Tally]], released: Released = RELEASED
) -> Analysis:
    with tempfile.TemporaryDirectory() as directory:
        journal = SQLiteJournal.open(write_journal(Path(directory), days))
        try:
            rollups = read_days(journal, min(days), max(days))
        finally:
            journal.close()
    return analyse(rollups, released)


def passing_after_gaps() -> dict[date, list[Tally]]:
    return {
        day: [
            *every_table(),
            Tally(
                usage(
                    UsageTable.COMMANDS,
                    gap=(GapBucket.UNDER_1S if index < 7 else GapBucket.UNDER_5S).value,
                    stderr_discarded=Answer.NO.value,
                ),
                index + 1,
            ),
        ]
        for index, day in enumerate(TWO_WEEKS)
    }


class UsageUniquenessTests(unittest.TestCase):
    def test_every_exportable_table_and_value_kind_is_measured(self) -> None:
        analysis = analysed(dict.fromkeys(TWO_WEEKS, every_table()))
        exportable = {
            table.name
            for table in USAGE_TABLES.values()
            if table.export is Export.EXPORTABLE
        }
        self.assertEqual(exportable, {row[0] for row in analysis.steps[0].row_shares})
        self.assertLessEqual(
            {column.kind for table in EXPORTED for column in table.columns},
            set(DOMAINS),
        )
        self.assertNotIn(
            ValueKind.SITE,
            {column.kind for table in EXPORTED for column in key_columns(table)},
        )

    def test_a_rare_row_and_an_edited_skill_fail_the_test(self) -> None:
        days = {day: every_table() for day in TWO_WEEKS}
        rare = usage(UsageTable.LOOPS, error_code="covered_by_modal")
        edited = usage(UsageTable.FLAGS, skill=EDITED_SKILL)
        days[TWO_WEEKS[3]] = [*days[TWO_WEEKS[3]], Tally(rare)]
        days[TWO_WEEKS[9]] = [*days[TWO_WEEKS[9]], Tally(edited)]
        analysis = analysed(days)
        unlisted = analysis.verdict.unlisted_rows
        self.assertEqual(1, len(unlisted))
        self.assertEqual(EDITED_SKILL, unlisted[0][1][1])
        daily = analysis.steps[0]
        self.assertIn(
            (UsageTable.LOOPS, (VERSION, SKILL, *rare.keys), "1"), daily.rare_rows
        )
        self.assertEqual(
            {TWO_WEEKS[3].isoformat(), TWO_WEEKS[9].isoformat()},
            set(daily.unique_periods),
        )
        self.assertFalse(analysis.verdict.passes)
        self.assertIsNone(analysis.verdict.step)
        self.assertIn(
            UsageTable.LOOPS, {row[0] for row in analysis.verdict.failing_rows}
        )
        self.assertTrue(analysis.verdict.unique_periods)

    def test_capping_gaps_makes_the_weeks_identical(self) -> None:
        analysis = analysed(passing_after_gaps())
        steps = analysis.steps
        self.assertEqual(14, len(steps[0].unique_periods))
        self.assertEqual(2, len(steps[1].unique_periods))
        self.assertTrue(steps[2].changed)
        self.assertEqual(2, steps[2].distinct_payloads)
        self.assertEqual(1, steps[3].distinct_payloads)
        self.assertEqual(2, steps[3].largest_group)
        self.assertEqual(
            [False, False, False, True], [step.passes for step in steps[:4]]
        )
        self.assertFalse(steps[4].changed)
        self.assertTrue(steps[5].changed)
        self.assertEqual({1.0}, set(steps[6].row_shares.values()))
        self.assertTrue(analysis.verdict.passes)
        self.assertEqual(3, analysis.verdict.step)
        self.assertEqual((), analysis.verdict.unlisted_rows)
        self.assertIsNotNone(steps[3].value_space_bits)
        assert steps[3].value_space_bits is not None
        assert steps[2].value_space_bits is not None
        self.assertLess(steps[3].value_space_bits, steps[2].value_space_bits)

    def test_without_a_released_list_every_row_is_unlisted(self) -> None:
        analysis = analysed(passing_after_gaps(), Released())
        self.assertFalse(analysis.verdict.released_supplied)
        self.assertEqual(
            set(analysis.steps[0].row_shares), set(analysis.verdict.unlisted_rows)
        )
        self.assertFalse(analysis.verdict.passes)
        self.assertEqual(3, analysis.verdict.step)
        self.assertIsNone(analysis.steps[3].value_space_bits)

    def test_a_low_frequency_row_on_consecutive_days_links_them(self) -> None:
        days = {day: every_table() for day in TWO_WEEKS}
        linking = usage(UsageTable.FLAGS, flag=ResultFlag.DOWNLOADS.value)
        for day in TWO_WEEKS[3:5]:
            days[day] = [*days[day], Tally(linking)]
        analysis = analysed(days)
        row = (UsageTable.FLAGS, (VERSION, SKILL, *linking.keys), "1")
        self.assertEqual((row,), analysis.steps[0].linking_rows)
        self.assertNotIn(row, analysis.steps[0].rare_rows)
        self.assertAlmostEqual(2 / 14, analysis.steps[0].row_shares[row])

    def test_the_command_opens_only_a_named_existing_journal(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            absent = Path(directory) / "absent"
            with self.assertRaises(SystemExit), mock.patch("sys.stderr", io.StringIO()):
                main([str(absent), "--first", "2026-10-19", "--last", "2026-11-01"])
            self.assertFalse(absent.exists())
            path = write_journal(Path(directory), passing_after_gaps())
            arguments = [str(path), "--first", "2026-10-19", "--last", "2026-11-01"]
            listed = [
                *arguments,
                "--released-version",
                VERSION,
                "--released-skill",
                SKILL,
            ]
            self.assertEqual(0, main(listed, io.StringIO()))
            self.assertEqual(1, main(arguments, io.StringIO()))

    def test_the_command_leaves_the_named_journal_and_no_copy_behind(self) -> None:
        days = {
            EXPIRED_MONDAY + timedelta(days=offset): every_table()
            for offset in range(14)
        }
        arguments = ["--first", "2026-08-03", "--last", "2026-08-16"]
        with tempfile.TemporaryDirectory() as directory:
            scratch = Path(directory) / "scratch"
            scratch.mkdir()
            path = write_journal(Path(directory), days)
            database = path / JOURNAL_FILE
            before = database.read_bytes()
            events, version = recorded(database)
            self.assertTrue(events)
            with mock.patch("tempfile.tempdir", str(scratch)):
                self.assertEqual(1, main([str(path), *arguments], io.StringIO()))
                self.assertEqual([], list(scratch.iterdir()))
                with (
                    mock.patch(
                        "tests.usage_uniqueness.read_days",
                        side_effect=RuntimeError("analysis failed"),
                    ),
                    self.assertRaises(RuntimeError),
                ):
                    main([str(path), *arguments], io.StringIO())
                self.assertEqual([], list(scratch.iterdir()))
            self.assertEqual(before, database.read_bytes())
            self.assertEqual((events, version), recorded(database))
            for sidecar in set(path.iterdir()) - {database}:
                self.assertIn(sidecar.name, SIDECARS)
                self.assertEqual(0o600, stat.S_IMODE(sidecar.stat().st_mode))
            wal = path / f"{JOURNAL_FILE}-wal"
            self.assertFalse(wal.exists() and wal.stat().st_size)
            journal = SQLiteJournal.open(
                path,
                clock=lambda: datetime.combine(EXPIRED_MONDAY, time(12), tzinfo=UTC),
            )
            try:
                self.assertEqual(
                    len(EXPORTED),
                    len(
                        [
                            row
                            for rows in journal.exportable_rollups(
                                EXPIRED_MONDAY
                            ).values()
                            for row in rows
                        ]
                    ),
                )
            finally:
                journal.close()


def recorded(database: Path) -> tuple[list[tuple[object, ...]], object]:
    connection = sqlite3.connect(f"{database.as_uri()}?immutable=1", uri=True)
    try:
        events = [
            tuple(row)
            for row in connection.execute(
                "SELECT * FROM journal_events ORDER BY sequence"
            )
        ]
        version = connection.execute(
            "SELECT schema_version FROM journal_metadata"
        ).fetchone()[0]
    finally:
        connection.close()
    return events, version


if __name__ == "__main__":
    unittest.main()
