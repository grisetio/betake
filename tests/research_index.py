from __future__ import annotations

import re
from collections import Counter
from collections.abc import Iterable
from datetime import date

RESEARCH_DIRECTORY = "docs/research"
INDEX_NAME = "README.md"
INDEX_PATH = f"{RESEARCH_DIRECTORY}/{INDEX_NAME}"
HEADER = ("Date", "Report", "Status", "Finding")
CURRENT = "current"
HISTORICAL = "historical"
SUPERSEDED_PREFIX = "superseded by "
REPORT_LINK = re.compile(r"\[([^\]]+)\]\(([^)\s]+)\)")
ISO_DATE = re.compile(r"\d{4}-\d{2}-\d{2}")
SEPARATOR_CELL = re.compile(r":?-{3,}:?")


def research_reports(tracked: Iterable[str]) -> frozenset[str]:
    prefix = f"{RESEARCH_DIRECTORY}/"
    return frozenset(
        name.removeprefix(prefix)
        for name in tracked
        if name.startswith(prefix) and name.endswith(".md") and name != INDEX_PATH
    )


def table_rows(text: str) -> list[tuple[int, list[str]]]:
    rows = []
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if not stripped.startswith("|"):
            continue
        cells = [cell.strip() for cell in stripped.strip("|").split("|")]
        if tuple(cells) == HEADER or all(map(SEPARATOR_CELL.fullmatch, cells)):
            continue
        rows.append((number, cells))
    return rows


def linked_report(cell: str) -> str | None:
    match = REPORT_LINK.fullmatch(cell)
    if match is None or match[1] != match[2]:
        return None
    return match[2]


def date_problem(cell: str) -> str | None:
    if ISO_DATE.fullmatch(cell):
        try:
            date.fromisoformat(cell)
        except ValueError:
            pass
        else:
            return None
    return f"{cell!r} is not a YYYY-MM-DD date"


def status_problem(cell: str, report: str, reports: frozenset[str]) -> str | None:
    if cell in (CURRENT, HISTORICAL):
        return None
    if not cell.startswith(SUPERSEDED_PREFIX):
        return (
            f"{cell!r} is not {CURRENT}, {HISTORICAL}, or {SUPERSEDED_PREFIX}<report>"
        )
    successor = linked_report(cell.removeprefix(SUPERSEDED_PREFIX))
    if successor is None:
        return f"{cell!r} does not link the report that supersedes it"
    if successor == report:
        return f"{report} supersedes itself"
    if successor not in reports:
        return f"{report} is superseded by {successor}, which does not exist"
    return None


def index_problems(text: str, reports: frozenset[str]) -> list[str]:
    problems = []
    indexed: Counter[str] = Counter()
    for number, cells in table_rows(text):
        if len(cells) != len(HEADER):
            problems.append(f"line {number}: {len(cells)} cells, not {len(HEADER)}")
            continue
        when, report_cell, status, finding = cells
        report = linked_report(report_cell)
        if report is None:
            problems.append(f"line {number}: {report_cell!r} does not link a report")
            continue
        indexed[report] += 1
        found = [
            None if report in reports else f"{report} does not exist",
            date_problem(when),
            status_problem(status, report, reports),
            None if finding else f"{report} has no finding",
        ]
        problems.extend(f"line {number}: {problem}" for problem in found if problem)
    problems.extend(
        f"{report} is indexed {count} times"
        for report, count in sorted(indexed.items())
        if count > 1
    )
    problems.extend(
        f"{report} is missing from the index"
        for report in sorted(reports - indexed.keys())
    )
    return problems
