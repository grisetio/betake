from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from typing import Any

from tests.firefox_build_support import FIXTURE_DIR, environment_differences
from tests.firefox_eme import (
    DECIDED_EME,
    DRIVER_PREFS_SOURCE,
    EME_PAGE,
    EME_RUN,
    WIDEVINE,
    basic_answer,
    cdm_files,
    cdm_prefs,
    configuration_answers,
    eme_outcome,
    key_system_answers,
    media_plugin_prefs,
    openh264_download_ended,
)
from tests.live_engines import PROXY_PORT_PREFS


def report(**changes: object) -> dict[str, Any]:
    return {
        "run": EME_RUN,
        "ua": "Mozilla/5.0",
        "elapsedMs": 1203,
        "api": {"requestMediaKeySystemAccess": True},
        "systems": [
            {
                "keySystem": "com.widevine.alpha",
                "case": "mp4",
                "ms": 1128,
                "ok": True,
                "name": None,
                "message": None,
            },
            {
                "keySystem": "com.widevine.alpha",
                "case": "hw-all",
                "ms": 0,
                "ok": False,
                "name": "NotSupportedError",
                "message": "Key system configuration is not supported",
            },
        ],
        "session": [
            {
                "keySystem": "com.widevine.alpha",
                "createMediaKeys": {"ms": 337, "ok": True},
                "message": {"type": "license-request", "bytes": 2},
            }
        ],
        "capabilities": [],
        "notes": [],
        **changes,
    }


class EmeOutcomeTests(unittest.TestCase):
    def test_timings_and_the_build_line_never_differ(self) -> None:
        later = report(ua="Mozilla/5.0 other", elapsedMs=9)
        later["systems"][0]["ms"] = 3
        later["session"][0]["createMediaKeys"]["ms"] = 20

        self.assertEqual(
            [], environment_differences(eme_outcome(report()), eme_outcome(later))
        )

    def test_a_different_answer_names_its_key_system_and_configuration(self) -> None:
        rejected = report()
        rejected["systems"][0].update(
            ok=False, name="NotSupportedError", message="Widevine EME disabled"
        )

        differences = environment_differences(
            eme_outcome(report()), eme_outcome(rejected)
        )

        self.assertEqual(["systems"], [d.split(":", 1)[0] for d in differences])
        self.assertNotEqual(
            configuration_answers(report()), configuration_answers(rejected)
        )

    def test_answers_are_keyed_by_key_system_and_configuration(self) -> None:
        self.assertEqual(
            {
                "com.widevine.alpha mp4": "granted",
                "com.widevine.alpha hw-all": (
                    "NotSupportedError: Key system configuration is not supported"
                ),
            },
            configuration_answers(report()),
        )
        self.assertEqual("granted", basic_answer(report(), WIDEVINE))

    def test_a_key_systems_answers_leave_out_its_namesakes(self) -> None:
        experiment = report()
        experiment["systems"].append(
            {
                "keySystem": "com.widevine.alpha.experiment",
                "case": "mp4",
                "ok": False,
                "name": "NotSupportedError",
                "message": "Key system is unsupported",
            }
        )

        self.assertEqual(
            ["com.widevine.alpha mp4", "com.widevine.alpha hw-all"],
            list(key_system_answers(experiment, WIDEVINE)),
        )

    def test_a_spent_budget_is_an_outcome(self) -> None:
        self.assertNotEqual(
            eme_outcome(report()),
            eme_outcome(report(notes=["budget spent before org.w3.clearkey mp4"])),
        )


class MediaPluginNetworkTests(unittest.TestCase):
    def test_the_profile_reaches_mozillas_service_through_the_recorder(self) -> None:
        prefs = media_plugin_prefs(4321)

        self.assertIn("aus5.mozilla.org", str(prefs["media.gmp-manager.url"]))
        self.assertIs(True, prefs["media.gmp-manager.updateEnabled"])
        self.assertEqual({4321}, {prefs[name] for name in PROXY_PORT_PREFS})

    def test_the_parity_test_runs_the_drivers_own_eme_setting(self) -> None:
        self.assertEqual({"media.eme.enabled": False}, DECIDED_EME)
        self.assertIn(
            'prefs.set("media.eme.enabled", false);',
            DRIVER_PREFS_SOURCE.read_text(encoding="utf-8"),
        )

    def test_the_fixture_page_is_served_from_the_fixture_directory(self) -> None:
        self.assertTrue((FIXTURE_DIR / EME_PAGE.split("?", 1)[0]).is_file())


class ProfileTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.profile = Path(directory.name)

    def test_any_file_under_the_widevine_directory_counts_as_a_cdm(self) -> None:
        self.assertEqual([], cdm_files(self.profile))

        version = self.profile / "gmp-widevinecdm" / "4.10.3112.0"
        version.mkdir(parents=True)
        (version / "manifest.json").write_text("{}")
        (self.profile / "gmp-gmpopenh264").mkdir()

        self.assertEqual(
            ["gmp-widevinecdm/4.10.3112.0/manifest.json"], cdm_files(self.profile)
        )

    def test_only_saved_widevine_prefs_count_as_a_cdm_install(self) -> None:
        (self.profile / "prefs.js").write_text(
            'user_pref("media.gmp-gmpopenh264.lastInstallStart", 1793000000);\n'
            'user_pref("media.gmp-manager.lastCheck", 1793000000);\n'
            'user_pref("media.gmp-widevinecdm.lastInstallStart", 1793000001);\n'
        )

        self.assertEqual(
            ["media.gmp-widevinecdm.lastInstallStart"], cdm_prefs(self.profile)
        )

    def test_openh264s_download_ends_in_success_or_a_recorded_failure(self) -> None:
        prefs = self.profile / "prefs.js"
        self.assertFalse(openh264_download_ended(self.profile))

        prefs.write_text('user_pref("media.gmp-gmpopenh264.lastInstallStart", 1);\n')
        self.assertFalse(openh264_download_ended(self.profile))

        for line in (
            'user_pref("media.gmp-gmpopenh264.lastDownloadFailed", 2);\n',
            'user_pref("media.gmp-gmpopenh264.lastDownload", 2);\n',
        ):
            with self.subTest(line=line):
                prefs.write_text(line)
                self.assertTrue(openh264_download_ended(self.profile))


if __name__ == "__main__":
    unittest.main()
