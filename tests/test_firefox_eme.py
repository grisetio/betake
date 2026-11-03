from __future__ import annotations

import tempfile
import unittest
from pathlib import Path
from typing import Any

from tests.firefox_build_support import FIXTURE_DIR, environment_differences
from tests.firefox_eme import (
    EME_PAGE,
    EME_RUN,
    basic_widevine_answer,
    cdm_files,
    cdm_installed,
    configuration_answers,
    eme_outcome,
    media_plugin_prefs,
    unexpected_requests,
)
from tests.live_engines import PROXY_PORT_PREFS
from tests.outside_requests import OutsideRequest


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
        self.assertEqual("granted", basic_widevine_answer(report()))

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

    def test_only_untunnelled_requests_beyond_openh264_are_unexpected(self) -> None:
        self.assertEqual(
            ["CONNECT example.com:443"],
            unexpected_requests(
                (
                    OutsideRequest("aus5.mozilla.org:443", "CONNECT", tunnelled=True),
                    OutsideRequest("ciscobinary.openh264.org:443", "CONNECT"),
                    OutsideRequest("example.com:443", "CONNECT"),
                )
            ),
        )

    def test_the_fixture_page_is_served_from_the_fixture_directory(self) -> None:
        self.assertTrue((FIXTURE_DIR / EME_PAGE.split("?", 1)[0]).is_file())


class CdmFileTests(unittest.TestCase):
    def test_the_cdm_counts_once_its_library_is_in_a_version_directory(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            profile = Path(directory)
            version = profile / "gmp-widevinecdm" / "4.10.3112.0"
            version.mkdir(parents=True)
            (version / "manifest.json").write_text("{}")

            self.assertFalse(cdm_installed(profile))

            (version / "libwidevinecdm.dylib").write_bytes(b"")

            self.assertTrue(cdm_installed(profile))
            self.assertEqual(
                [
                    "gmp-widevinecdm/4.10.3112.0/libwidevinecdm.dylib",
                    "gmp-widevinecdm/4.10.3112.0/manifest.json",
                ],
                cdm_files(profile),
            )


if __name__ == "__main__":
    unittest.main()
