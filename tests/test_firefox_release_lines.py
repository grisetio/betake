from __future__ import annotations

import contextlib
import csv
import importlib
import io
import shutil
import sys
import tempfile
import unittest
from datetime import date
from pathlib import Path
from types import ModuleType
from typing import Any

from tests.firefox_build_support import ENGINE_DIR, REPOSITORY
from tests.test_firefox_patchset import SyntheticSource


def load_release_lines() -> ModuleType:
    if str(ENGINE_DIR) not in sys.path:
        sys.path.insert(0, str(ENGINE_DIR))
    return importlib.import_module("release_lines")


release_lines = load_release_lines()
ReleaseLine: Any = release_lines.ReleaseLine
FIXTURES = REPOSITORY / "fixtures"

RELEASES = {
    "firefox-140.5.0esr": ("140.5.0", "2026-06-02", "esr"),
    "firefox-151.0": ("151.0", "2026-06-02", "major"),
    "firefox-151.0.1": ("151.0.1", "2026-06-09", "stability"),
    "firefox-152.0": ("152.0", "2026-06-16", "major"),
    "firefox-140.6.0esr": ("140.6.0", "2026-06-16", "esr"),
    "firefox-153.0": ("153.0", "2026-06-30", "major"),
    "firefox-153.0esr": ("153.0", "2026-06-30", "esr"),
    "firefox-140.7.0esr": ("140.7.0", "2026-07-14", "esr"),
    "firefox-153.0.1": ("153.0.1", "2026-07-07", "stability"),
    "firefox-154.0": ("154.0", "2026-07-14", "major"),
    "firefox-153.1.0esr": ("153.1.0", "2026-07-14", "esr"),
    "firefox-154.0b3": ("154.0b3", "2026-07-01", "dev"),
}


def product_details() -> dict[str, object]:
    return {
        "releases": {
            key: {"version": version, "date": published, "category": category}
            for key, (version, published, category) in RELEASES.items()
        }
    }


def advisory(name: str, *fixed_in: str, exploited: tuple[str, ...] = ()) -> Any:
    return release_lines.Advisory(name, fixed_in, exploited)


ADVISORIES = [
    advisory("mfsa2026-1", "Firefox 152", "Firefox ESR 140.6"),
    advisory("mfsa2026-2", "Firefox 153.0.1", exploited=("CVE-2026-1",)),
    advisory("mfsa2026-3", "Firefox 154", "Firefox ESR 153.1", "Firefox ESR 140.7"),
]

WHOLE = release_lines.Window(date(2026, 6, 1), date(2026, 7, 31))


def versions(releases: object) -> list[str]:
    assert isinstance(releases, tuple)
    return [str(release.version) for release in releases]


class TrackedLineTests(unittest.TestCase):
    def test_esr_follows_only_the_newest_branch_from_its_first_release(self) -> None:
        esr = release_lines.line_releases(product_details(), ReleaseLine.ESR)

        tracked = release_lines.tracked_releases(esr, ReleaseLine.ESR)

        self.assertEqual(versions(tracked), ["140.5", "140.6", "153.0", "153.1"])

    def test_rapid_keeps_majors_and_dots_and_drops_betas(self) -> None:
        rapid = release_lines.line_releases(product_details(), ReleaseLine.RAPID)

        tracked = release_lines.tracked_releases(rapid, ReleaseLine.RAPID)

        self.assertEqual(
            versions(tracked),
            ["151.0", "151.0.1", "152.0", "153.0", "153.0.1", "154.0"],
        )


class LineCountTests(unittest.TestCase):
    def test_counts_builds_rebases_and_security_releases_per_line(self) -> None:
        counts = release_lines.line_counts(product_details(), ADVISORIES, WHOLE)

        rapid = counts[ReleaseLine.RAPID]
        esr = counts[ReleaseLine.ESR]
        self.assertEqual(
            (rapid.releases, rapid.majors, rapid.security_releases), (6, 4, 3)
        )
        self.assertEqual((esr.releases, esr.majors, esr.security_releases), (4, 2, 2))

    def test_a_security_release_the_other_line_lacks_that_day_counts_alone(
        self,
    ) -> None:
        counts = release_lines.line_counts(product_details(), ADVISORIES, WHOLE)

        self.assertEqual(counts[ReleaseLine.RAPID].alone_security_releases, 1)
        self.assertEqual(counts[ReleaseLine.ESR].alone_security_releases, 0)

    def test_an_exploited_flaw_counts_only_on_the_line_it_was_fixed_on(self) -> None:
        counts = release_lines.line_counts(product_details(), ADVISORIES, WHOLE)

        self.assertEqual(counts[ReleaseLine.RAPID].exploited_advisories, 1)
        self.assertEqual(counts[ReleaseLine.ESR].exploited_advisories, 0)

    def test_an_esr_branch_that_began_before_the_window_is_no_rebase(self) -> None:
        window = release_lines.Window(date(2026, 7, 1), date(2026, 7, 31))

        counts = release_lines.line_counts(product_details(), ADVISORIES, window)

        self.assertEqual(counts[ReleaseLine.ESR].majors, 0)
        self.assertEqual(counts[ReleaseLine.ESR].releases, 1)

    def test_build_hours_scale_with_the_measured_build(self) -> None:
        counts = release_lines.line_counts(product_details(), ADVISORIES, WHOLE)

        self.assertEqual(counts[ReleaseLine.RAPID].build_hours(90), 9.0)


class LagTests(unittest.TestCase):
    def test_esr_gap_counts_rapid_majors_ahead_of_the_tracked_branch(self) -> None:
        window = release_lines.Window(date(2026, 6, 16), date(2026, 7, 14))

        gap = release_lines.esr_major_gap(product_details(), window)

        self.assertEqual((gap.smallest, gap.largest), (0, 12))

    def test_rapid_catch_up_counts_days_behind_each_new_major(self) -> None:
        window = release_lines.Window(date(2026, 6, 16), date(2026, 7, 31))

        for catch_up, behind in ((0, 0), (1, 3), (7, 21)):
            with self.subTest(catch_up=catch_up):
                self.assertEqual(
                    release_lines.days_behind_newest_major(
                        product_details(), window, catch_up
                    ),
                    behind,
                )


class AdoptionTests(unittest.TestCase):
    def test_each_major_reads_the_share_of_the_week_it_shipped_in(self) -> None:
        report = {
            "data": {
                "populations": {
                    "default": [
                        {"x": "2026-06-15", "y": 44.5},
                        {"x": "2026-06-08", "y": 5.0},
                        {"x": "2026-06-29", "y": 46.0},
                    ]
                }
            }
        }
        rapid = release_lines.line_releases(product_details(), ReleaseLine.RAPID)

        shares = release_lines.release_week_shares(
            release_lines.adoption_series(report), rapid, WHOLE
        )

        self.assertEqual(
            [(share.version, share.week, share.percent) for share in shares],
            [
                ("152.0", date(2026, 6, 15), 44.5),
                ("153.0", date(2026, 6, 29), 46.0),
            ],
        )

    def test_a_report_without_points_is_refused(self) -> None:
        with self.assertRaises(release_lines.ReportDataError):
            release_lines.adoption_series({"data": {}})


WIKIMEDIA = """date\tos_family\tos_major\tbrowser_family\tbrowser_major\tview_count
2026-10-25\tMac OS X\t10\tFirefox\t159\t30
2026-10-25\tMac OS X\t-\tFirefox\t153\t10
2026-10-25\tMac OS X\t15\tFirefox\t153\t10
2026-10-25\tMac OS X\t10\tChrome\t153\t500
2026-10-25\tWindows\t10\tFirefox\t153\t500
2026-10-18\tMac OS X\t10\tFirefox\t158\t20
2026-08-30\tMac OS X\t10\tFirefox\t155\t20
"""


class PageviewTests(unittest.TestCase):
    def test_shares_are_per_week_within_one_os_and_browser(self) -> None:
        rows = csv.DictReader(io.StringIO(WIKIMEDIA), delimiter="\t")
        window = release_lines.Window(date(2026, 9, 1), date(2026, 10, 31))

        weeks = release_lines.pageview_shares(rows, "Mac OS X", "Firefox", window)

        self.assertEqual(
            [(week.period, week.views) for week in weeks],
            [(date(2026, 10, 18), 20), (date(2026, 10, 25), 50)],
        )
        self.assertEqual(weeks[1].percent, {"159": 60.0, "153": 40.0})
        self.assertEqual(weeks[1].total(["153", "140"]), 40.0)

    def test_statcounter_versions_merge_by_major_within_the_family(self) -> None:
        rows = [
            ["Browser Version", "Market Share Perc. (Oct 2026)"],
            ["Firefox 159.0", "3"],
            ["Firefox 153.0", "0.5"],
            ["Firefox 153.6", "0.5"],
            ["Chrome 153.0", "40"],
            ["Firefox Other", "9"],
        ]

        shares = release_lines.family_shares(rows, "Firefox")

        self.assertEqual(shares, {"159": 75.0, "153": 25.0})

    def test_a_table_without_the_family_is_refused(self) -> None:
        with self.assertRaises(release_lines.ReportDataError):
            release_lines.family_shares([["Chrome 153.0", "1"]], "Firefox")


EXPLOITED_ADVISORY = """\
announced: October 20, 2026
fixed_in:
- Firefox 158.0.1
title: Security Vulnerability fixed in Firefox 158.0.1
advisories:
  CVE-2026-0001:
    title: Use-after-free in the example component
    description: |
      We are aware of this flaw being exploited in the wild.
"""


class RecordedDataTests(unittest.TestCase):
    def test_cadence_reads_recorded_releases_and_advisory_files(self) -> None:
        output = io.StringIO()
        with tempfile.TemporaryDirectory() as directory:
            (Path(directory) / "mfsa2026-200.yml").write_text(
                EXPLOITED_ADVISORY, encoding="utf-8"
            )
            with contextlib.redirect_stdout(output):
                status = release_lines.main(
                    [
                        "cadence",
                        "--product-details",
                        str(FIXTURES / "mozilla-product-details" / "firefox.json"),
                        "--advisories",
                        str(FIXTURES / "mozilla-security-advisories"),
                        "--advisories",
                        directory,
                        "--build-minutes",
                        "90",
                        "--since",
                        "2026-07-21",
                        "--until",
                        "2026-10-31",
                    ]
                )

        self.assertEqual(0, status)
        self.assertEqual(
            [
                "line\treleases\tmajors\tsecurity\tsecurity-alone\texploited\tbuild-hours",
                "rapid\t5\t4\t2\t1\t1\t7.5",
                "esr\t3\t1\t1\t0\t0\t4.5",
            ],
            output.getvalue().splitlines(),
        )


class PortTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)
        self.source = SyntheticSource(self.root)
        self.source.add_patch(1, "a.cpp", 20, "MOZ_HEADLESS_ONE")
        self.trees = {"from": self.source.repository}

    def tree(self, ref: str, rewrite: dict[str, str]) -> None:
        tree = self.root / ref
        shutil.copytree(self.source.repository / "widget", tree / "widget")
        target = tree / "widget" / "a.cpp"
        text = target.read_text()
        for old, new in rewrite.items():
            text = text.replace(old, new)
        target.write_text(text)
        self.trees[ref] = tree

    def outcomes(self, to_ref: str) -> list[Any]:
        def fetch(ref: str, path: str) -> bytes | None:
            source = self.trees[ref] / path
            return source.read_bytes() if source.is_file() else None

        patch_set = release_lines.patchset.PatchSet.load(self.source.engine)
        return release_lines.port_outcomes(patch_set, "from", to_ref, fetch)

    def test_a_patch_whose_context_only_moved_ports_cleanly(self) -> None:
        self.tree("moved", {"line 2\n": "line 2\nnew a\nnew b\n"})

        [outcome] = self.outcomes("moved")

        self.assertTrue(outcome.clean)

    def test_a_patch_whose_context_changed_reports_its_conflicting_file(
        self,
    ) -> None:
        self.tree("rewritten", {"line 20\nline 21\n": "line twenty\nline 21\n"})

        [outcome] = self.outcomes("rewritten")

        self.assertEqual((outcome.conflicts, outcome.files), (1, ("widget/a.cpp",)))

    def test_churn_lists_the_patched_files_each_step_changed(self) -> None:
        self.tree("same", {})
        self.tree("edited", {"line 30\n": "line thirty\n"})
        patch_set = release_lines.patchset.PatchSet.load(self.source.engine)

        def fetch(ref: str, path: str) -> bytes | None:
            source = self.trees[ref] / path
            return source.read_bytes() if source.is_file() else None

        steps = release_lines.changed_paths(
            patch_set, ["from", "same", "edited"], fetch
        )

        self.assertEqual(
            steps,
            [("from", "same", ()), ("same", "edited", ("widget/a.cpp",))],
        )

    def test_a_file_missing_at_the_target_is_refused(self) -> None:
        self.trees["empty"] = self.root / "empty"

        with self.assertRaises(release_lines.patchset.PatchSetError):
            self.outcomes("empty")


if __name__ == "__main__":
    unittest.main()
