from __future__ import annotations

import argparse
import math
import os
import sqlite3
import sys
import tempfile
from collections import Counter
from collections.abc import Callable, Mapping, Sequence
from dataclasses import dataclass
from datetime import date, timedelta
from enum import StrEnum
from pathlib import Path
from typing import Final, TextIO

from betake.journal import (
    MAX_DAILY_COUNT,
    ROLLUP_PREFIX,
    USAGE_TABLES,
    Answer,
    CountBucket,
    EventOutcome,
    Export,
    GapBucket,
    ResultFlag,
    RollupColumn,
    RollupTable,
    SQLiteJournal,
    UsageTable,
    ValueKind,
)
from betake.protocol.errors import STABLE_ERROR_CODES
from betake.registry import REGISTRY, CommandKind, command_for_operation

JOURNAL_FILE: Final[str] = "operational-journal.sqlite3"
MIN_DAYS: Final[int] = 7
CROWD_SENDERS: Final[int] = 10
DEFAULT_FLOOR: Final[float] = 0.5
OTHER: Final[str] = "other"
OWN_COMMAND: Final[str] = "operation"
EXPORTED: Final[tuple[RollupTable, ...]] = tuple(
    table for table in USAGE_TABLES.values() if table.export is Export.EXPORTABLE
)
GAP_THIRDS: Final[Mapping[str, str]] = {
    GapBucket.FIRST: GapBucket.FIRST,
    GapBucket.UNDER_1S: "<5s",
    GapBucket.UNDER_5S: "<5s",
    GapBucket.UNDER_30S: "5s-2m",
    GapBucket.UNDER_2M: "5s-2m",
    GapBucket.UNDER_10M: "2m+",
    GapBucket.LONGER: "2m+",
}

Key = tuple[UsageTable, tuple[str, ...]]
Row = tuple[UsageTable, tuple[str, ...], str]


class CountForm(StrEnum):
    CAPPED = "capped"
    PRESENCE = "presence"


def _capped(count: int) -> str:
    if count == 1:
        return "1"
    return "2-4" if count <= 4 else "5+"


COUNT_FORMS: Final[Mapping[CountForm, tuple[Callable[[int], str], int]]] = {
    CountForm.CAPPED: (_capped, 3),
    CountForm.PRESENCE: (lambda _count: "present", 1),
}


@dataclass(frozen=True, slots=True)
class Released:
    versions: frozenset[str] | None = None
    skills: frozenset[str] | None = None

    @property
    def supplied(self) -> bool:
        return self.versions is not None and self.skills is not None

    def lists(self, row: Row) -> bool:
        version, skill = row[1][0], row[1][1]
        return (
            self.versions is not None
            and self.skills is not None
            and version in self.versions
            and skill in self.skills
        )


Domain = frozenset[str] | int | None


def _values(members: type[StrEnum]) -> frozenset[str]:
    return frozenset(member.value for member in members)


DOMAINS: Final[Mapping[ValueKind, Callable[[Released, int], Domain]]] = {
    ValueKind.DAY: lambda _released, _days: 1,
    ValueKind.VERSION: lambda released, _days: released.versions,
    ValueKind.SKILL: lambda released, _days: released.skills,
    ValueKind.OPERATION: lambda _released, _days: frozenset(
        {"", *(command.operation for command in REGISTRY)}
    ),
    ValueKind.ERROR_CODE: lambda _released, _days: frozenset({"", *STABLE_ERROR_CODES}),
    ValueKind.OUTCOME: lambda _released, _days: _values(EventOutcome),
    ValueKind.COMMAND_KIND: lambda _released, _days: frozenset(
        kind.value for kind in CommandKind
    ),
    ValueKind.RESULT_FLAG: lambda _released, _days: _values(ResultFlag),
    ValueKind.GAP_BUCKET: lambda _released, _days: _values(GapBucket),
    ValueKind.COUNT_BUCKET: lambda _released, _days: _values(CountBucket),
    ValueKind.ANSWER: lambda _released, _days: _values(Answer),
    ValueKind.COUNT: lambda _released, days: (MAX_DAILY_COUNT - 1) * days,
}


def key_columns(table: RollupTable) -> tuple[RollupColumn, ...]:
    return tuple(
        column
        for column in (*ROLLUP_PREFIX, *table.keys)
        if column.kind is not ValueKind.DAY
    )


def _neighbour_command(column: RollupColumn) -> bool:
    return column.kind is ValueKind.OPERATION and column.name != OWN_COMMAND


def _foldable(column: RollupColumn) -> bool:
    return column.kind is ValueKind.ERROR_CODE or _neighbour_command(column)


def _family(value: str) -> str:
    command = command_for_operation(value)
    return value if command is None else command.kind.value


STEP_NAMES: Final[tuple[str, ...]] = (
    "uncoarsened daily payloads",
    "time: day to ISO week",
    "counts: exact to capped or presence",
    "durations and gaps: at most three buckets",
    "rare codes: fold below the floor into other",
    "dimensions: neighbour command to command family",
    "single-row reports",
)
STEP_COLUMNS: Final[Mapping[int, Callable[[RollupColumn], bool]]] = {
    1: lambda column: column.kind is ValueKind.DAY,
    2: lambda column: column.kind is ValueKind.COUNT,
    3: lambda column: column.kind is ValueKind.GAP_BUCKET,
    4: _foldable,
    5: _neighbour_command,
}


@dataclass(frozen=True, slots=True)
class Period:
    label: str
    ordinal: int
    days: int
    counts: Counter[Key]


@dataclass(frozen=True, slots=True)
class StepReport:
    step: int
    name: str
    columns: tuple[str, ...]
    changed: bool
    periods: tuple[str, ...]
    empty_periods: tuple[str, ...]
    distinct_payloads: int
    largest_group: int
    unique_periods: tuple[str, ...]
    row_shares: Mapping[Row, float]
    rare_rows: tuple[Row, ...]
    linking_rows: tuple[Row, ...]
    value_space_bits: float | None
    passes: bool


@dataclass(frozen=True, slots=True)
class Verdict:
    passes: bool
    step: int | None
    unlisted_rows: tuple[Row, ...]
    released_supplied: bool
    failing_rows: tuple[Row, ...]
    unique_periods: tuple[str, ...]


@dataclass(frozen=True, slots=True)
class Analysis:
    days: tuple[date, ...]
    weeks_dropped_days: tuple[date, ...]
    steps: tuple[StepReport, ...]
    verdict: Verdict


def read_days(
    journal: SQLiteJournal, first: date, last: date
) -> dict[date, Mapping[str, list[dict[str, object]]]]:
    return {
        first + timedelta(days=offset): journal.exportable_rollups(
            first + timedelta(days=offset)
        )
        for offset in range((last - first).days + 1)
    }


def _snapshot(source: Path, target: Path) -> None:
    target.mkdir(mode=0o700)
    database = target / JOURNAL_FILE
    os.close(
        os.open(database, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    )
    reader = sqlite3.connect(
        f"{(source / JOURNAL_FILE).resolve().as_uri()}?mode=ro", uri=True
    )
    try:
        writer = sqlite3.connect(database)
        try:
            reader.backup(writer)
        finally:
            writer.close()
    finally:
        reader.close()


def snapshot_days(
    source: Path, first: date, last: date
) -> dict[date, Mapping[str, list[dict[str, object]]]]:
    with tempfile.TemporaryDirectory(prefix="betake-uniqueness-") as scratch:
        copy = Path(scratch) / "journal"
        _snapshot(source, copy)
        journal = SQLiteJournal.open(copy)
        try:
            return read_days(journal, first, last)
        finally:
            journal.close()


def _day_counts(rollups: Mapping[str, list[dict[str, object]]]) -> Counter[Key]:
    counts: Counter[Key] = Counter()
    for table in EXPORTED:
        names = tuple(column.name for column in key_columns(table))
        for row in rollups[table.name]:
            count = row[table.count]
            assert type(count) is int
            counts[table.name, tuple(str(row[name]) for name in names)] += count
    return counts


def _weeks(days: Sequence[Period]) -> tuple[list[Period], list[date]]:
    by_week: dict[tuple[int, int], list[Period]] = {}
    for day in days:
        iso = date.fromisoformat(day.label).isocalendar()
        by_week.setdefault((iso.year, iso.week), []).append(day)
    weeks: list[Period] = []
    dropped: list[date] = []
    for (year, week), members in by_week.items():
        if len(members) < 7:
            dropped.extend(date.fromisoformat(member.label) for member in members)
            continue
        total: Counter[Key] = Counter()
        for member in members:
            total.update(member.counts)
        monday = date.fromisocalendar(year, week, 1)
        weeks.append(Period(f"{year}-W{week:02d}", monday.toordinal() // 7, 7, total))
    return weeks, dropped


def _shares(
    periods: Sequence[Period], present: Callable[[Key], set[str]]
) -> Counter[str]:
    seen: Counter[str] = Counter()
    for period in periods:
        found: set[str] = set()
        for key in period.counts:
            found |= present(key)
        seen.update(found)
    return seen


def _fold_keep(periods: Sequence[Period], floor: float) -> frozenset[str]:
    def foldable_values(key: Key) -> set[str]:
        table = USAGE_TABLES[key[0]]
        return {
            f"{column.kind.value}:{value}"
            for column, value in zip(key_columns(table), key[1], strict=True)
            if _foldable(column)
        }

    active = [period for period in periods if period.counts]
    seen = _shares(active, foldable_values)
    return frozenset(
        value
        for value, count in seen.items()
        if active and count / len(active) >= floor
    )


def _map_value(
    step: int, column: RollupColumn, value: str, keep: frozenset[str]
) -> str:
    if step >= 3 and column.kind is ValueKind.GAP_BUCKET:
        value = GAP_THIRDS.get(value, value)
    if step >= 4 and _foldable(column) and f"{column.kind.value}:{value}" not in keep:
        value = OTHER
    if step >= 5 and _neighbour_command(column):
        value = _family(value)
    return value


def _payload(
    period: Period, step: int, keep: frozenset[str], form: CountForm
) -> frozenset[Row]:
    merged: Counter[Key] = Counter()
    for (table_name, values), count in period.counts.items():
        table = USAGE_TABLES[table_name]
        merged[
            table_name,
            tuple(
                _map_value(step, column, value, keep)
                for column, value in zip(key_columns(table), values, strict=True)
            ),
        ] += count
    shown = COUNT_FORMS[form][0] if step >= 2 else str
    return frozenset(
        (name, values, shown(count)) for (name, values), count in merged.items()
    )


def _value_space(
    step: int, released: Released, days: int, keep: frozenset[str], form: CountForm
) -> float | None:
    bits = 0.0
    for table in EXPORTED:
        combinations = 1
        for column in key_columns(table):
            domain = DOMAINS[column.kind](released, days)
            if domain is None:
                return None
            assert isinstance(domain, frozenset)
            combinations *= len(
                {_map_value(step, column, value, keep) for value in domain}
            )
        values = (
            COUNT_FORMS[form][1]
            if step >= 2
            else DOMAINS[ValueKind.COUNT](released, days)
        )
        assert isinstance(values, int)
        bits += combinations * math.log2(values + 1)
    return bits


def _measure(
    step: int,
    payloads: Sequence[tuple[Period, frozenset[Row]]],
    floor: float,
    *,
    changed: bool,
    value_space_bits: float | None,
) -> StepReport:
    active = [(period, payload) for period, payload in payloads if payload]
    groups = Counter(payload for _period, payload in active)
    appearances: Counter[Row] = Counter()
    ordinals: dict[Row, set[int]] = {}
    for period, payload in active:
        appearances.update(payload)
        for row in payload:
            ordinals.setdefault(row, set()).add(period.ordinal)
    shares = {row: count / len(active) for row, count in appearances.items()}
    rare = tuple(sorted(row for row, count in appearances.items() if count == 1))
    linking = tuple(
        sorted(
            row
            for row, share in shares.items()
            if share < floor
            and appearances[row] > 1
            and any(ordinal + 1 in ordinals[row] for ordinal in ordinals[row])
        )
    )
    unique = tuple(period.label for period, payload in active if groups[payload] == 1)
    select = STEP_COLUMNS.get(step)
    columns = (
        ()
        if select is None
        else tuple(
            f"{table.name}.{column.name}"
            for table in EXPORTED
            for column in table.columns
            if select(column)
        )
    )
    payload_unit = step < 6
    return StepReport(
        step,
        STEP_NAMES[step],
        columns,
        changed,
        tuple(period.label for period, _payload in active),
        tuple(period.label for period, payload in payloads if not payload),
        len(groups),
        max(groups.values(), default=0),
        unique,
        shares,
        rare,
        linking,
        value_space_bits,
        len(active) >= 2
        and not rare
        and not linking
        and (not unique or not payload_unit),
    )


def analyse(
    days: Mapping[date, Mapping[str, list[dict[str, object]]]],
    released: Released,
    *,
    floor: float = DEFAULT_FLOOR,
    form: CountForm = CountForm.CAPPED,
) -> Analysis:
    daily = [
        Period(day.isoformat(), day.toordinal(), 1, _day_counts(rollups))
        for day, rollups in sorted(days.items())
    ]
    weekly, dropped = _weeks(daily)
    steps: list[StepReport] = []
    previous: list[frozenset[Row]] | None = None
    for step in range(7):
        periods = daily if step == 0 else weekly
        keep = _fold_keep(periods, floor)
        payloads = [(period, _payload(period, step, keep, form)) for period in periods]
        current = [payload for _period, payload in payloads]
        steps.append(
            _measure(
                step,
                payloads,
                floor,
                changed=step in (0, 1) or (step < 6 and current != previous),
                value_space_bits=(
                    _value_space(
                        step, released, periods[0].days if periods else 1, keep, form
                    )
                    if step < 6
                    else None
                ),
            )
        )
        previous = current
    unlisted = tuple(
        sorted(
            {
                row
                for period in daily
                for row in _payload(period, 0, frozenset(), form)
                if not released.lists(row)
            }
        )
    )
    passing = next((report.step for report in steps if report.passes), None)
    final = steps[-1]
    return Analysis(
        tuple(sorted(days)),
        tuple(dropped),
        tuple(steps),
        Verdict(
            passes=not unlisted and passing is not None,
            step=passing,
            unlisted_rows=unlisted,
            released_supplied=released.supplied,
            failing_rows=tuple(sorted({*final.rare_rows, *final.linking_rows})),
            unique_periods=steps[5].unique_periods,
        ),
    )


def describe(row: Row) -> str:
    table = USAGE_TABLES[row[0]]
    keys = ", ".join(
        f"{column.name}={value!r}"
        for column, value in zip(key_columns(table), row[1], strict=True)
    )
    return f"{row[0]}({keys}) = {row[2]}"


def _crowd(share: float) -> str:
    return f"N ~ {math.ceil(CROWD_SENDERS / share)}"


def render(analysis: Analysis, out: TextIO) -> None:
    verdict = analysis.verdict
    out.write(
        f"days {analysis.days[0]} to {analysis.days[-1]} ({len(analysis.days)})\n"
        if analysis.days
        else "no days\n"
    )
    if analysis.weeks_dropped_days:
        out.write(
            "days outside complete ISO weeks, left out from step 1: "
            + ", ".join(day.isoformat() for day in analysis.weeks_dropped_days)
            + "\n"
        )
    out.write("\nmeasure 1, unlisted values (the same at every step)\n")
    if not verdict.released_supplied:
        out.write(
            "  no released versions and skill hashes supplied: "
            "every row counts as unlisted\n"
        )
    out.write(f"  unlisted rows: {len(verdict.unlisted_rows)}\n")
    out.writelines(f"    {describe(row)}\n" for row in verdict.unlisted_rows)
    for report in analysis.steps:
        out.write(f"\nstep {report.step}: {report.name}\n")
        if report.step in STEP_COLUMNS:
            out.write(
                "  declared columns: "
                + (", ".join(report.columns) if report.columns else "none")
                + "\n"
            )
            if not report.changed:
                out.write("  changes nothing on this data\n")
        out.write(
            f"  periods with rows: {len(report.periods)}"
            f", empty: {len(report.empty_periods)}\n"
        )
        if len(report.periods) < 2:
            out.write("  fewer than two periods: uniqueness cannot be judged\n")
        if report.step < 6:
            out.write(
                f"  measure 2: {report.distinct_payloads} distinct payloads, "
                f"largest identical group {report.largest_group}\n"
            )
            if report.unique_periods:
                out.write(
                    "    unique periods: " + ", ".join(report.unique_periods) + "\n"
                )
        out.write("  measure 3, row frequency:\n")
        for row, share in sorted(
            report.row_shares.items(), key=lambda item: (item[1], item[0])
        ):
            suffix = f", {_crowd(share)}" if report.step == 6 else ""
            out.write(f"    p={share:.2f}{suffix} {describe(row)}\n")
        out.write(f"  measure 4, rare rows: {len(report.rare_rows)}\n")
        for row in report.rare_rows:
            out.write(f"    {describe(row)}\n")
        out.write(f"  measure 5, linking rows: {len(report.linking_rows)}\n")
        for row in report.linking_rows:
            out.write(f"    {describe(row)}\n")
        if report.step < 6:
            out.write(
                "  measure 6, value space: "
                + (
                    f"2^{report.value_space_bits:.1f} payloads\n"
                    if report.value_space_bits is not None
                    else "not computable: version and skill hash are open "
                    "without a released list\n"
                )
            )
        out.write(f"  passes: {'yes' if report.passes else 'no'}\n")
    out.write("\nstep 7: verdict\n")
    if verdict.passes:
        out.write(f"  pass after step {verdict.step}\n")
        out.write(
            "  check that each row the consumers need has an N the project can name\n"
        )
        return
    out.write("  fail\n")
    if verdict.unlisted_rows:
        out.write(f"  measure 1 is {len(verdict.unlisted_rows)}, not 0\n")
    if verdict.step is not None:
        out.write(f"  the rows pass after step {verdict.step}\n")
        return
    if verdict.unique_periods:
        out.write(
            "  unique payloads after step 5: "
            + ", ".join(verdict.unique_periods)
            + "\n"
        )
    for row in verdict.failing_rows:
        out.write(f"  rare or linking after step 6: {describe(row)}\n")


def _share(text: str) -> float:
    value = float(text)
    if not 0 < value <= 1:
        raise argparse.ArgumentTypeError("floor must be in (0, 1]")
    return value


def main(argv: Sequence[str] | None = None, out: TextIO = sys.stdout) -> int:
    parser = argparse.ArgumentParser(prog="python -m tests.usage_uniqueness")
    parser.add_argument("journal", type=Path)
    parser.add_argument("--first", type=date.fromisoformat, required=True)
    parser.add_argument("--last", type=date.fromisoformat, required=True)
    parser.add_argument("--released-version", action="append", dest="versions")
    parser.add_argument("--released-skill", action="append", dest="skills")
    parser.add_argument("--floor", type=_share, default=DEFAULT_FLOOR)
    parser.add_argument(
        "--counts", type=CountForm, choices=list(CountForm), default=CountForm.CAPPED
    )
    arguments = parser.parse_args(argv)
    if (arguments.last - arguments.first).days + 1 < MIN_DAYS:
        parser.error(f"the test needs at least {MIN_DAYS} consecutive days")
    if not (arguments.journal / JOURNAL_FILE).is_file():
        parser.error(f"{arguments.journal} holds no {JOURNAL_FILE}")
    days = snapshot_days(arguments.journal, arguments.first, arguments.last)
    analysis = analyse(
        days,
        Released(
            None if arguments.versions is None else frozenset(arguments.versions),
            None if arguments.skills is None else frozenset(arguments.skills),
        ),
        floor=arguments.floor,
        form=arguments.counts,
    )
    render(analysis, out)
    return 0 if analysis.verdict.passes else 1


if __name__ == "__main__":
    raise SystemExit(main())
