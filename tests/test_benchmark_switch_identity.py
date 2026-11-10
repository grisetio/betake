from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from unittest import mock

from benchmark.switch.arms import (
    BASELINE,
    CANDIDATE,
    Arm,
    ArmError,
    arms_from,
    require_public_identity,
)
from benchmark.switch.broker_main import camoufox_config
from benchmark.switch.safety import SafetyError
from benchmark.switch.system_identity import (
    CORES_COMMAND,
    LANGUAGES_COMMAND,
    SCREEN_COMMAND,
    SystemIdentityError,
    SystemValues,
    is_synthetic,
    parse_languages,
    read_system_values,
    system_identity,
)
from live_web.installation import BrokerEngine
from live_web.ublock_policy import UBLOCK_ID
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.windowed_diff import DISPLAYS_COMMAND

DISPLAYS = {
    "SPDisplaysDataType": [
        {
            "spdisplays_ndrvs": [
                {
                    "spdisplays_main": "spdisplays_yes",
                    "_spdisplays_pixels": "3024 x 1964",
                    "_spdisplays_resolution": "1512 x 982 @ 120.00Hz",
                }
            ]
        }
    ]
}
SCREEN = {"visible": [0, 0, 1512, 950], "edr": 16}
LANGUAGES = '(\n    "en-US",\n    "ms-MY"\n)'


def values(**changes: object) -> SystemValues:
    base = SystemValues(
        points=(1512, 982),
        pixels=(3024, 1964),
        refresh_hz=120.0,
        visible=(0.0, 0.0, 1512.0, 950.0),
        extended_range=16.0,
        logical_cores=12,
        time_zone="Europe/Paris",
        languages=("en-US", "ms-MY"),
    )
    return SystemValues(**{**base.__dict__, **changes})


def fake_run(*command: str) -> str:
    outputs = {
        DISPLAYS_COMMAND: json.dumps(DISPLAYS),
        SCREEN_COMMAND: json.dumps(SCREEN),
        CORES_COMMAND: "12",
        LANGUAGES_COMMAND: LANGUAGES,
    }
    return outputs[command]


class SystemIdentityTests(unittest.TestCase):
    def test_reads_the_display_zone_languages_and_cores(self) -> None:
        read = read_system_values(
            fake_run, lambda _path: "/var/db/timezone/zoneinfo/Europe/Paris"
        )

        self.assertEqual(values(), read)

    def test_builds_an_identity_from_this_macs_values(self) -> None:
        identity = system_identity(values())

        self.assertEqual((1512, 982), (identity.screen.width, identity.screen.height))
        self.assertEqual(
            (0, 32, 1512, 950),
            (
                identity.available.left,
                identity.available.top,
                identity.available.width,
                identity.available.height,
            ),
        )
        self.assertEqual(2, identity.pixel_ratio)
        self.assertEqual((30, True), (identity.colour_depth, identity.hdr))
        self.assertEqual(120, identity.refresh_rate)
        self.assertEqual(12, identity.logical_cores)
        self.assertEqual("Europe/Paris", identity.time_zone)
        self.assertEqual(("en-US", "ms-MY"), identity.languages)
        self.assertFalse(is_synthetic(identity))

    def test_a_standard_range_display_presents_24_bit_colour(self) -> None:
        identity = system_identity(values(extended_range=1.0))

        self.assertEqual((24, False), (identity.colour_depth, identity.hdr))

    def test_unusable_values_refuse(self) -> None:
        with self.assertRaises(SystemIdentityError):
            system_identity(values(languages=()))
        with self.assertRaises(SystemIdentityError):
            read_system_values(fake_run, lambda _path: "/etc/elsewhere")

    def test_language_lists_keep_order_and_drop_repeats(self) -> None:
        self.assertEqual(
            ("en-GB", "fr"), parse_languages('(\n    "en-GB",\n    fr,\n    "EN-gb"\n)')
        )


class PublicIdentityTests(unittest.TestCase):
    def test_the_synthetic_identity_is_refused_for_public_runs(self) -> None:
        with self.assertRaises(SafetyError):
            require_public_identity(SYNTHETIC_IDENTITY)
        require_public_identity(system_identity(values()))

    def test_a_synthetic_zone_or_language_list_is_refused_for_public_runs(
        self,
    ) -> None:
        own = system_identity(values())
        for changed in (
            replace(own, time_zone=SYNTHETIC_IDENTITY.time_zone),
            replace(own, languages=SYNTHETIC_IDENTITY.languages),
        ):
            with self.subTest(changed=changed), self.assertRaises(SafetyError):
                require_public_identity(changed)

    def test_loopback_arms_keep_the_synthetic_identity_on_the_patched_build(
        self,
    ) -> None:
        camoufox = Arm(BASELINE, Path("/c"))
        patched = Arm(CANDIDATE, Path("/p"))

        self.assertIsNone(camoufox.machine_identity)
        self.assertIs(SYNTHETIC_IDENTITY, patched.machine_identity)
        self.assertNotIn("--camoufox-identity", camoufox.broker_command())

    def test_public_arms_give_both_engines_this_macs_identity(self) -> None:
        identity = system_identity(values())
        camoufox = Arm(BASELINE, Path("/c"), identity=identity)
        patched = Arm(CANDIDATE, Path("/p"), identity=identity)

        self.assertIs(identity, camoufox.machine_identity)
        self.assertIs(identity, patched.machine_identity)
        self.assertIn("--camoufox-identity", camoufox.broker_command(strict=True))
        self.assertNotIn("--camoufox-identity", patched.broker_command())
        record = camoufox.identity_record()
        assert isinstance(record, dict)
        self.assertEqual("system", record["source"])


@unittest.skipUnless(importlib.util.find_spec("camoufox"), "camoufox is not installed")
class CamoufoxIdentityTests(unittest.TestCase):
    def test_camoufox_presents_this_macs_screen_cores_zone_and_languages(
        self,
    ) -> None:
        generated = {
            "screen.width": 1920,
            "window.devicePixelRatio": 1.0,
            "navigator.hardwareConcurrency": 8,
            "timezone": "Europe/Paris",
            "locale:language": "en",
            "locale:region": "US",
            "locale:all": "en-US, en, fr-FR",
            "webGl:vendor": "kept",
        }

        config = camoufox_config(generated, system_identity(values()))

        self.assertEqual(1512, config["screen.width"])
        self.assertEqual(
            (0, 25, 1512, 906),
            tuple(
                config[f"screen.avail{side}"]
                for side in ("Left", "Top", "Width", "Height")
            ),
        )
        self.assertEqual(2.0, config["window.devicePixelRatio"])
        self.assertEqual(30, config["screen.colorDepth"])
        self.assertEqual(12, config["navigator.hardwareConcurrency"])
        self.assertEqual("Europe/Paris", config["timezone"])
        self.assertEqual(
            ("en", "US"), (config["locale:language"], config["locale:region"])
        )
        self.assertEqual("en-US, ms-MY", config["locale:all"])
        self.assertEqual("kept", config["webGl:vendor"])
        self.assertLessEqual(
            int(str(config["window.screenY"])) + int(str(config["window.outerHeight"])),
            32 + 950,
        )


class PhishingListTests(unittest.TestCase):
    def build(self, root: Path, phishing_list: Path | None) -> dict[BrokerEngine, Arm]:
        engines = {root / "camoufox": BASELINE, root / "patched": CANDIDATE}
        with mock.patch(
            "benchmark.switch.arms.detect_engine", lambda path: engines[path]
        ):
            return dict(
                arms_from(
                    root / "camoufox",
                    root / "patched",
                    [root / "ublock"],
                    phishing_list=phishing_list,
                )
            )

    def test_ublock_without_a_phishing_list_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            (root / "ublock").mkdir()
            (root / "ublock" / "manifest.json").write_text(
                json.dumps({"browser_specific_settings": {"gecko": {"id": UBLOCK_ID}}})
            )

            with self.assertRaises(ArmError):
                self.build(root, None)
            arms = self.build(root, root / "phishing-filter.txt")

        self.assertIsNone(arms[BASELINE].phishing_list)
        self.assertEqual(root / "phishing-filter.txt", arms[CANDIDATE].phishing_list)


if __name__ == "__main__":
    unittest.main()
