from __future__ import annotations

import unittest
from dataclasses import dataclass
from datetime import date
from pathlib import Path

from live_web.firefox_releases import FirefoxVersion, ReleaseLine
from live_web.security_advisories import (
    AdvisoryError,
    advisory_file_url,
    parse_advisory,
    reports_exploitation,
)

FIXTURES = (
    Path(__file__).resolve().parents[1] / "fixtures" / "mozilla-security-advisories"
)
PINNED_COMMIT = "dc82650a7cac9a46e72cbac90ab2a3b07ed7ec8e"
SOURCE = (
    "https://github.com/mozilla/foundation-security-advisories/blob/"
    f"{PINNED_COMMIT}/announce/{{year}}/{{name}}.yml"
)


@dataclass(frozen=True)
class RealAdvisory:
    name: str
    announced: date
    exploited: tuple[str, ...]
    statement: str

    @property
    def source(self) -> str:
        return SOURCE.format(year=self.name[4:8], name=self.name)


REAL_ADVISORIES = (
    RealAdvisory(
        "mfsa2016-92",
        date(2016, 11, 30),
        ("CVE-2016-9079",),
        "An exploit built on this vulnerability has been discovered in the wild",
    ),
    RealAdvisory(
        "mfsa2019-18",
        date(2019, 6, 18),
        ("CVE-2019-11707",),
        "We are aware of targeted attacks in the wild abusing this flaw.",
    ),
    RealAdvisory(
        "mfsa2020-50",
        date(2020, 11, 17),
        ("CVE-2020-15999",),
        "While Project Zero did discover instances of this vulnerability being "
        "exploited in the wild against Chrome",
    ),
    RealAdvisory(
        "mfsa2021-32",
        date(2021, 7, 14),
        (),
        "To the best of our understanding, this issue was not abused in the wild.",
    ),
    RealAdvisory(
        "mfsa2022-09",
        date(2022, 3, 5),
        ("CVE-2022-26485", "CVE-2022-26486"),
        "We have had reports of attacks in the wild abusing this flaw.",
    ),
    RealAdvisory(
        "mfsa2022-24",
        date(2022, 6, 28),
        (),
        "These applications have had known vulnerabilities, exploited in the wild "
        "(although we know of none exploited through Firefox)",
    ),
    RealAdvisory(
        "mfsa2023-40",
        date(2023, 9, 12),
        ("CVE-2023-4863",),
        "We are aware of this issue being exploited in other products in the wild.",
    ),
    RealAdvisory(
        "mfsa2024-51",
        date(2024, 10, 9),
        ("CVE-2024-9680",),
        "We have had reports of this vulnerability being exploited in the wild.",
    ),
    RealAdvisory(
        "mfsa2025-19",
        date(2025, 3, 27),
        ("CVE-2025-2857",),
        "The original vulnerability was being exploited in the wild.",
    ),
    RealAdvisory(
        "mfsa2026-67",
        date(2026, 7, 14),
        (),
        "We are aware that exploit code for this is public however we are not "
        "aware of any attacks in the wild abusing this flaw.",
    ),
    RealAdvisory("mfsa2026-118", date(2026, 10, 27), (), ""),
    RealAdvisory("mfsa2026-120", date(2026, 10, 27), (), ""),
)


def load(name: str) -> str:
    return (FIXTURES / f"{name}.yml").read_text(encoding="utf-8")


class RealAdvisoryTests(unittest.TestCase):
    def test_every_fixture_is_listed_with_its_source(self) -> None:
        self.assertEqual(
            sorted(path.stem for path in FIXTURES.glob("*.yml")),
            sorted(advisory.name for advisory in REAL_ADVISORIES),
        )

    def test_each_real_advisory_parses_to_its_exploited_flaws(self) -> None:
        for real in REAL_ADVISORIES:
            with self.subTest(advisory=real.name, source=real.source):
                source = load(real.name)
                parsed = parse_advisory(real.name, source)

                self.assertIn(
                    " ".join(real.statement.split()), " ".join(source.split())
                )
                self.assertEqual(real.announced, parsed.announced)
                self.assertEqual(real.exploited, parsed.exploited)

    def test_fixtures_carry_both_kinds_of_statement(self) -> None:
        exploited = [real for real in REAL_ADVISORIES if real.exploited]
        denied = [
            real for real in REAL_ADVISORIES if not real.exploited and real.statement
        ]

        self.assertGreaterEqual(len(exploited), 1)
        self.assertGreaterEqual(len(denied), 1)

    def test_the_advisory_is_found_by_its_fixed_in_version_and_line(self) -> None:
        cases = (
            ("mfsa2024-51", ReleaseLine.RAPID, "131.0.2", True),
            ("mfsa2024-51", ReleaseLine.ESR, "128.3.1", True),
            ("mfsa2024-51", ReleaseLine.ESR, "115.16.1", True),
            ("mfsa2024-51", ReleaseLine.RAPID, "128.3.1", False),
            ("mfsa2024-51", ReleaseLine.ESR, "131.0.2", False),
            ("mfsa2026-118", ReleaseLine.RAPID, "159.0", True),
            ("mfsa2026-120", ReleaseLine.ESR, "153.6.0", True),
            ("mfsa2026-120", ReleaseLine.ESR, "153.6.1", False),
            ("mfsa2022-09", ReleaseLine.RAPID, "97.3.0", False),
            ("mfsa2021-32", ReleaseLine.RAPID, "1.0.1", False),
        )
        for name, line, version, fixes in cases:
            with self.subTest(advisory=name, line=line, version=version):
                advisory = parse_advisory(name, load(name))

                self.assertEqual(
                    fixes, advisory.fixes(line, FirefoxVersion.parse(version))
                )

    def test_an_advisory_is_fetched_from_its_year_in_the_pinned_branch(self) -> None:
        self.assertEqual(
            "https://raw.githubusercontent.com/mozilla/foundation-security-advisories"
            "/main/announce/2024/mfsa2024-51.yml",
            advisory_file_url("mfsa2024-51"),
        )


class StatementTests(unittest.TestCase):
    def test_unrecognised_in_the_wild_wording_counts_as_exploited(self) -> None:
        self.assertTrue(
            reports_exploitation("Attackers used this <b>in the  wild</b> last week.")
        )

    def test_a_denial_clears_only_its_own_sentence(self) -> None:
        self.assertTrue(
            reports_exploitation(
                "We are not aware of any attacks in the wild. "
                "A second flaw was exploited in the wild."
            )
        )

    def test_exploitability_without_in_the_wild_is_not_a_report(self) -> None:
        self.assertFalse(
            reports_exploitation(
                "We presume that with enough effort some of these could have been "
                "exploited to run arbitrary code."
            )
        )

    def test_announced_dates_in_every_form_mozilla_used_parse(self) -> None:
        template = (
            "announced: {}\nfixed_in:\n- Firefox 1\nadvisories:\n"
            "  CVE-2000-1:\n    description: none\n"
        )
        for text, expected in (
            ("October 9, 2024", date(2024, 10, 9)),
            ("July 9th, 2024", date(2024, 7, 9)),
            ("December 15th, 2025", date(2025, 12, 15)),
            ("Dec 10, 2024", date(2024, 12, 10)),
            ("August, 2018", None),
        ):
            with self.subTest(announced=text):
                parsed = parse_advisory("mfsa2000-01", template.format(text))

                self.assertEqual(expected, parsed.announced)

    def test_an_advisory_without_fixed_releases_is_refused(self) -> None:
        with self.assertRaises(AdvisoryError):
            parse_advisory("mfsa2000-01", "announced: May 1, 2000\nadvisories: {}\n")


if __name__ == "__main__":
    unittest.main()
