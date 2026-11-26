from __future__ import annotations

import argparse
import tempfile
import unittest
from pathlib import Path

from benchmark.efficiency.usage import ProcessRecord
from benchmark.engine import report_paths
from tests import firefox_lines


def report(**overrides: object) -> dict[str, object]:
    base: dict[str, object] = {
        "screen": {"width": 1440, "depth": 24},
        "fonts": ["Helvetica", "Menlo"],
        "rafMedianMs": 16.7,
        "jitterMs": 0.3,
    }
    return {**base, **overrides}


class DifferenceTests(unittest.TestCase):
    def test_nested_values_report_the_path_that_differs(self) -> None:
        left = report()
        right = report(screen={"width": 1440, "depth": 30})

        self.assertEqual(
            report_paths.differing_paths(left, right), {("screen", "depth")}
        )

    def test_a_key_present_in_one_report_only_is_a_difference(self) -> None:
        self.assertEqual(
            report_paths.differing_paths(report(), report(extra=1)), {("extra",)}
        )

    def test_top_level_timing_keys_are_ignored(self) -> None:
        self.assertEqual(
            report_paths.differing_paths(report(), report(rafMedianMs=8.3)), set()
        )

    def test_only_differences_seen_in_every_pairing_and_absent_within_a_build_count(
        self,
    ) -> None:
        esr = [report(jitterMs=0.2), report(jitterMs=0.4)]
        rapid = [
            report(jitterMs=0.5, fonts=["Helvetica"]),
            report(jitterMs=0.1, fonts=["Helvetica"]),
        ]

        self.assertEqual(report_paths.stable_differences(esr, rapid), [("fonts",)])
        self.assertEqual(report_paths.unstable_paths(esr), [("jitterMs",)])

    def test_value_at_follows_a_path_and_tolerates_a_missing_key(self) -> None:
        self.assertEqual(report_paths.value_at(report(), ("screen", "depth")), 24)
        self.assertIsNone(report_paths.value_at(report(), ("screen", "hdr")))


class TermsOfUseTests(unittest.TestCase):
    def test_frames_count_only_in_windows_whose_modal_is_open(self) -> None:
        samples = [
            {
                "at": 2000,
                "windows": [
                    {"modalOpen": False, "frames": ["about:blank"]},
                    {
                        "modalOpen": True,
                        "frames": ["chrome://browser/content/spotlight.html"],
                    },
                ],
            },
            {"at": 5000, "windows": [{"modalOpen": False, "frames": []}]},
        ]

        self.assertEqual(
            firefox_lines.modal_frames(samples),
            ["chrome://browser/content/spotlight.html"],
        )

    def test_variants_remove_acceptance_and_only_bypass_sets_the_bypass(
        self,
    ) -> None:
        unaccepted = firefox_lines.TOU_VARIANTS["unaccepted"]
        bypass = firefox_lines.TOU_VARIANTS["bypass"]

        self.assertEqual(set(unaccepted.values()), {None})
        self.assertIs(bypass["termsofuse.bypassNotification"], True)
        self.assertEqual(firefox_lines.TOU_VARIANTS["accepted"], {})


class ProfileTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.profile = Path(directory.name)

    def test_compatibility_reads_the_last_version_verbatim(self) -> None:
        (self.profile / "compatibility.ini").write_text(
            "[Compatibility]\nLastVersion=158.0.1_20260901000000/20260901000000\n"
            "LastOSABI=Darwin_aarch64-gcc3\n"
        )

        self.assertEqual(
            firefox_lines.compatibility(self.profile)["LastVersion"],
            "158.0.1_20260901000000/20260901000000",
        )

    def test_a_profile_without_compatibility_reads_empty(self) -> None:
        self.assertEqual(firefox_lines.compatibility(self.profile), {})

    def test_outcomes_follow_the_log_the_load_and_the_last_version(self) -> None:
        old = {"LastVersion": "158.0.1_1/1"}
        new = {"LastVersion": "159.0_2/2"}
        refused = "This profile was last used with a newer version of this app"

        for expected, after, loaded, log in (
            ("refused-downgrade", old, False, refused),
            ("failed", old, False, ""),
            ("migrated", new, True, ""),
            ("opened", old, True, ""),
        ):
            with self.subTest(expected=expected):
                self.assertEqual(
                    firefox_lines.profile_outcome(old, after, loaded, log), expected
                )


class RunPlanTests(unittest.TestCase):
    def test_rounds_rotate_which_build_goes_first(self) -> None:
        self.assertEqual(
            list(firefox_lines.interleaved(["esr", "rapid"], 3)),
            [
                (0, "esr"),
                (0, "rapid"),
                (1, "rapid"),
                (1, "esr"),
                (2, "esr"),
                (2, "rapid"),
            ],
        )

    def test_summary_reports_median_and_range(self) -> None:
        self.assertEqual(
            firefox_lines.summary([3.0, 1.0, 2.0]),
            {"median": 2.0, "min": 1.0, "max": 3.0, "n": 3},
        )

    def test_only_browsers_from_other_agents_hold_a_case_back(self) -> None:
        container = (
            "/nix/store/x-camoufox-browser/Camoufox.app/Contents/MacOS/"
            "plugin-container.app/Contents/MacOS/plugin-container -isForBrowser"
        )
        records = [
            ProcessRecord(825, 1, "", "/Applications/T3 Code (Nightly).app/T3 Code"),
            ProcessRecord(901, 1, "", "/Applications/Zen.app/Contents/MacOS/zen"),
            ProcessRecord(
                700, 1, "", "camoufox -profile /u/.local/share/betake/profile"
            ),
            ProcessRecord(701, 700, "", container),
            ProcessRecord(40, 1, "", "python -m tests.firefox_lines"),
            ProcessRecord(41, 40, "", "/snapshot/Nightly.app/Contents/MacOS/firefox"),
            ProcessRecord(950, 1, "", "/work/mine/Nightly.app/Contents/MacOS/firefox"),
            ProcessRecord(990, 1, "", "/work/other/Nightly.app/Contents/MacOS/firefox"),
            ProcessRecord(991, 990, "", container),
            ProcessRecord(992, 1, "", "bash -c tail -f x | grep Nightly.app/firefox"),
        ]

        self.assertEqual(
            firefox_lines.other_browsers(records, 40, ["/work/mine"]),
            [
                "990 /work/other/Nightly.app/Contents/MacOS/firefox",
                f"991 {container}",
            ],
        )

    def test_apps_are_named_on_the_command_line(self) -> None:
        app = firefox_lines.parse_app("esr=/tmp/Nightly.app")

        self.assertEqual(app.name, "esr")
        self.assertEqual(app.path, Path("/tmp/Nightly.app").resolve())
        with self.assertRaises(argparse.ArgumentTypeError):
            firefox_lines.parse_app("/tmp/Nightly.app")


if __name__ == "__main__":
    unittest.main()
