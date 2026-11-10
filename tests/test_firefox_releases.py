from __future__ import annotations

import json
import unittest
from datetime import UTC, date, datetime
from pathlib import Path

from live_web.firefox_releases import (
    DEFAULT_RELEASE_LINE,
    PRODUCT_DETAILS_URL,
    RELEASE_LINE_ENV,
    FirefoxVersion,
    ReleaseDataError,
    ReleaseLine,
    UpstreamRelease,
    line_releases,
    release_line_from_environment,
    running_branch,
)

FIXTURE = (
    Path(__file__).resolve().parents[1]
    / "fixtures"
    / "mozilla-product-details"
    / "firefox.json"
)


def product_details() -> object:
    return json.loads(FIXTURE.read_text(encoding="utf-8"))


def versions(releases: tuple[UpstreamRelease, ...]) -> list[str]:
    return [str(release.version) for release in releases]


class ReleaseLineTests(unittest.TestCase):
    def test_rapid_release_is_the_default_line(self) -> None:
        self.assertIs(ReleaseLine.RAPID, DEFAULT_RELEASE_LINE)
        self.assertIs(ReleaseLine.RAPID, release_line_from_environment({}))

    def test_the_line_is_a_single_typed_setting(self) -> None:
        for line in ReleaseLine:
            with self.subTest(line=line):
                self.assertIs(
                    line, release_line_from_environment({RELEASE_LINE_ENV: line.value})
                )
        with self.assertRaisesRegex(ValueError, RELEASE_LINE_ENV):
            release_line_from_environment({RELEASE_LINE_ENV: "nightly"})


class VersionTests(unittest.TestCase):
    def test_versions_order_by_number_and_ignore_trailing_zeros(self) -> None:
        ordered = ["157.0.1", "158.0", "158.0.1", "158.0.2", "159.0"]

        self.assertEqual(
            ordered,
            [
                str(version)
                for version in sorted(map(FirefoxVersion.parse, reversed(ordered)))
            ],
        )
        self.assertEqual(FirefoxVersion.parse("153.6"), FirefoxVersion.parse("153.6.0"))
        self.assertEqual(FirefoxVersion.parse("159"), FirefoxVersion.parse("159.0"))
        self.assertEqual(
            FirefoxVersion.parse("115.44.0esr"), FirefoxVersion.parse("115.44")
        )

    def test_prereleases_are_not_release_versions(self) -> None:
        for text in ("160.0b3", "161.0a1", "", "esr"):
            with self.subTest(version=text), self.assertRaises(ValueError):
                FirefoxVersion.parse(text)


def release(version: str, published_on: date) -> UpstreamRelease:
    return UpstreamRelease(FirefoxVersion.parse(version), published_on)


def ahead(branch_ahead: frozenset[FirefoxVersion]) -> list[str]:
    return [str(version) for version in sorted(branch_ahead)]


class RunningBranchTests(unittest.TestCase):
    def test_the_rapid_line_counts_every_newer_release(self) -> None:
        releases = line_releases(
            product_details(), ReleaseLine.RAPID, since=date(2026, 1, 1)
        )

        branch = running_branch(
            ReleaseLine.RAPID, FirefoxVersion.parse("158.0"), releases
        )

        self.assertEqual(["158.0.1", "159.0"], ahead(branch.ahead))
        self.assertEqual(FirefoxVersion.parse("159.0"), branch.newest)

    def test_esr_majors_come_from_the_esr_keys_in_product_details(self) -> None:
        releases = line_releases(
            product_details(), ReleaseLine.ESR, since=date(2026, 1, 1)
        )

        overlap = running_branch(
            ReleaseLine.ESR, FirefoxVersion.parse("115.44"), releases
        )
        behind_on_branch = running_branch(
            ReleaseLine.ESR, FirefoxVersion.parse("115.43"), releases
        )
        newer_major = running_branch(
            ReleaseLine.ESR, FirefoxVersion.parse("153.5.1"), releases
        )

        self.assertEqual([], ahead(overlap.ahead))
        self.assertEqual(FirefoxVersion.parse("115.44"), overlap.newest)
        self.assertEqual(["115.44"], ahead(behind_on_branch.ahead))
        self.assertEqual(["153.6"], ahead(newer_major.ahead))
        self.assertEqual(FirefoxVersion.parse("153.6"), newer_major.newest)

    def test_a_later_esr_major_counts_once_the_running_branch_stops_shipping(
        self,
    ) -> None:
        releases = (
            release("153.11", date(2027, 5, 18)),
            release("175.0", date(2027, 5, 18)),
            release("153.12", date(2027, 6, 15)),
            release("175.2", date(2027, 6, 15)),
            release("175.3", date(2027, 7, 13)),
            release("175.4", date(2027, 8, 10)),
        )

        last = running_branch(ReleaseLine.ESR, FirefoxVersion.parse("153.12"), releases)
        earlier = running_branch(
            ReleaseLine.ESR, FirefoxVersion.parse("153.11"), releases
        )

        self.assertEqual(["175.3", "175.4"], ahead(last.ahead))
        self.assertEqual(FirefoxVersion.parse("175.4"), last.newest)
        self.assertEqual(["153.12", "175.3", "175.4"], ahead(earlier.ahead))

    def test_a_branch_missing_from_the_data_is_superseded_by_later_majors(
        self,
    ) -> None:
        releases = (
            release("115.44", date(2026, 10, 27)),
            release("175.3", date(2027, 7, 13)),
        )

        branch = running_branch(
            ReleaseLine.ESR, FirefoxVersion.parse("153.12"), releases
        )

        self.assertEqual(["175.3"], ahead(branch.ahead))


class ProductDetailsTests(unittest.TestCase):
    def test_the_watcher_reads_mozillas_full_release_list(self) -> None:
        self.assertEqual(
            "https://product-details.mozilla.org/1.0/firefox.json", PRODUCT_DETAILS_URL
        )

    def test_the_rapid_line_holds_major_and_dot_releases_without_esr_or_betas(
        self,
    ) -> None:
        releases = line_releases(
            product_details(), ReleaseLine.RAPID, since=date(2026, 1, 1)
        )

        self.assertEqual(
            ["153.0", "157.0.1", "158.0", "158.0.1", "159.0"], versions(releases)
        )

    def test_the_esr_line_holds_only_esr_releases(self) -> None:
        releases = line_releases(
            product_details(), ReleaseLine.ESR, since=date(2026, 1, 1)
        )

        self.assertEqual(["115.44", "153.0", "153.5.1", "153.6"], versions(releases))

    def test_publication_is_dated_to_the_day_and_starts_at_midnight_utc(
        self,
    ) -> None:
        releases = line_releases(
            product_details(), ReleaseLine.RAPID, since=date(2026, 1, 1)
        )
        newest = releases[-1]

        self.assertEqual(date(2026, 10, 27), newest.published_on)
        self.assertEqual(datetime(2026, 10, 27, tzinfo=UTC), newest.published_at)

    def test_old_releases_fall_outside_the_horizon_but_the_newest_stays(
        self,
    ) -> None:
        recent = line_releases(
            product_details(), ReleaseLine.RAPID, since=date(2026, 10, 14)
        )
        future = line_releases(
            product_details(), ReleaseLine.RAPID, since=date(2027, 1, 1)
        )

        self.assertEqual(["158.0.1", "159.0"], versions(recent))
        self.assertEqual(["159.0"], versions(future))

    def test_unreadable_product_details_are_refused(self) -> None:
        for document in (
            [],
            {"releases": {}},
            {"releases": {"firefox-159.0": {"category": "major", "date": "soon"}}},
            {
                "releases": {
                    "firefox-159.0": {
                        "category": "major",
                        "date": "27 October 2026",
                        "version": "159.0",
                    }
                }
            },
        ):
            with self.subTest(document=document), self.assertRaises(ReleaseDataError):
                line_releases(document, ReleaseLine.RAPID, since=date(2026, 1, 1))


if __name__ == "__main__":
    unittest.main()
