from __future__ import annotations

import unittest

from tests.instruction_claims import REPOSITORY_ROOT, load_repository
from tests.research_index import (
    INDEX_PATH,
    index_problems,
    research_reports,
)

SAMPLE_REPORTS = frozenset({"alpha-2026-10.md", "beta-2026-11.md", "set/gamma.md"})

SAMPLE_INDEX = """# Research index

| Date | Report | Status | Finding |
| --- | --- | --- | --- |
| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | superseded by [beta-2026-11.md](beta-2026-11.md) | Alpha held. |
| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | current | Beta holds. |
| 2026-10-30 | [set/gamma.md](set/gamma.md) | historical | Gamma's subject is gone. |
"""


def with_row(replaced: str, row: str) -> str:
    return "\n".join(
        row if replaced in line else line for line in SAMPLE_INDEX.splitlines()
    )


class IndexCheckTests(unittest.TestCase):
    def test_an_index_with_every_report_and_valid_entries_is_accepted(self) -> None:
        self.assertEqual([], index_problems(SAMPLE_INDEX, SAMPLE_REPORTS))

    def test_a_report_missing_from_the_index_is_refused(self) -> None:
        self.assertEqual(
            ["delta.md is missing from the index"],
            index_problems(SAMPLE_INDEX, SAMPLE_REPORTS | {"delta.md"}),
        )

    def test_an_entry_for_a_report_that_does_not_exist_is_refused(self) -> None:
        text = SAMPLE_INDEX + "| 2026-11-03 | [gone.md](gone.md) | current | Gone. |\n"
        self.assertEqual(
            ["line 8: gone.md does not exist"], index_problems(text, SAMPLE_REPORTS)
        )

    def test_entries_without_a_valid_status_are_refused(self) -> None:
        for status in ("", "obsolete", "superseded", "superseded by beta-2026-11.md"):
            with self.subTest(status=status):
                text = with_row(
                    "beta-2026-11.md](beta-2026-11.md) | current",
                    f"| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | {status} | Beta. |",
                )
                problems = index_problems(text, SAMPLE_REPORTS)
                self.assertEqual(1, len(problems))
                self.assertTrue(problems[0].startswith("line 6: "))

    def test_superseded_by_a_report_that_does_not_exist_is_refused(self) -> None:
        text = with_row(
            "superseded by",
            "| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | "
            "superseded by [omega.md](omega.md) | Alpha held. |",
        )
        self.assertEqual(
            [
                "line 5: alpha-2026-10.md is superseded by omega.md, which does not exist"
            ],
            index_problems(text, SAMPLE_REPORTS),
        )

    def test_a_report_superseded_by_itself_is_refused(self) -> None:
        text = with_row(
            "superseded by",
            "| 2026-10-01 | [alpha-2026-10.md](alpha-2026-10.md) | "
            "superseded by [alpha-2026-10.md](alpha-2026-10.md) | Alpha held. |",
        )
        self.assertEqual(
            ["line 5: alpha-2026-10.md supersedes itself"],
            index_problems(text, SAMPLE_REPORTS),
        )

    def test_entries_without_a_date_or_finding_are_refused(self) -> None:
        for when, finding in (
            ("2026-13-01", "Beta."),
            ("October", "Beta."),
            ("2026-11-02", ""),
        ):
            with self.subTest(when=when, finding=finding):
                text = with_row(
                    "| current |",
                    f"| {when} | [beta-2026-11.md](beta-2026-11.md) | current | {finding} |",
                )
                self.assertEqual(1, len(index_problems(text, SAMPLE_REPORTS)))

    def test_a_report_indexed_twice_is_refused(self) -> None:
        text = (
            SAMPLE_INDEX
            + "| 2026-11-02 | [beta-2026-11.md](beta-2026-11.md) | current | Beta. |\n"
        )
        self.assertEqual(
            ["beta-2026-11.md is indexed 2 times"], index_problems(text, SAMPLE_REPORTS)
        )

    def test_reports_are_tracked_markdown_under_research_except_the_index(self) -> None:
        tracked = {
            "docs/research/README.md",
            "docs/research/alpha-2026-10.md",
            "docs/research/set/gamma.md",
            "docs/research/data.csv",
            "docs/decisions.md",
        }
        self.assertEqual(
            frozenset({"alpha-2026-10.md", "set/gamma.md"}), research_reports(tracked)
        )


class TrackedIndexTests(unittest.TestCase):
    def test_the_index_lists_every_research_report_with_a_valid_status(self) -> None:
        text = (REPOSITORY_ROOT / INDEX_PATH).read_text(encoding="utf-8")
        reports = research_reports(load_repository().tracked)
        self.assertTrue(reports)
        self.assertEqual([], index_problems(text, reports))


if __name__ == "__main__":
    unittest.main()
