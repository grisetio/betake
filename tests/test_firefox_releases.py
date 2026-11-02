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
    same_branch,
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

    def test_an_esr_build_stays_on_its_own_major(self) -> None:
        running = FirefoxVersion.parse("153.5.1")

        self.assertTrue(
            same_branch(ReleaseLine.ESR, running, FirefoxVersion.parse("153.6.0"))
        )
        self.assertFalse(
            same_branch(ReleaseLine.ESR, running, FirefoxVersion.parse("115.44.0"))
        )
        self.assertTrue(
            same_branch(ReleaseLine.RAPID, running, FirefoxVersion.parse("159.0"))
        )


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
