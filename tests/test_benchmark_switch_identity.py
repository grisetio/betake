from __future__ import annotations

import importlib.util
import json
import tempfile
import unittest
from contextlib import ExitStack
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
from benchmark.switch.broker_main import camoufox_config, pin_machine
from benchmark.switch.safety import SafetyError
from live_web import installation
from live_web.installation import BROKER_ENGINE_ENV, BrokerEngine
from live_web.machine_identity import DATA_DIR_ENV, encoded_identity, identity_path
from live_web.machine_measure import measure_machine
from live_web.ublock_policy import UBLOCK_ID
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY
from tests.test_machine_measure import MAC_IDENTITY


class PublicIdentityTests(unittest.TestCase):
    def test_the_synthetic_identity_is_refused_for_public_runs(self) -> None:
        with self.assertRaises(SafetyError):
            require_public_identity(SYNTHETIC_IDENTITY)
        require_public_identity(MAC_IDENTITY)

    def test_a_synthetic_zone_or_language_list_is_refused_for_public_runs(
        self,
    ) -> None:
        own = MAC_IDENTITY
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

    def test_the_patched_broker_keeps_presenting_the_imported_identity(
        self,
    ) -> None:
        with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
            data_dir = Path(directory)
            stored = identity_path(data_dir)
            stored.parent.mkdir(mode=0o700)
            stored.write_bytes(encoded_identity(SYNTHETIC_IDENTITY))
            stored.chmod(0o600)
            environ = {DATA_DIR_ENV: directory}
            pin_machine(stack, {**environ, BROKER_ENGINE_ENV: "camoufox"})
            self.assertIs(measure_machine, installation.measure_machine)
            pin_machine(
                stack,
                {**environ, BROKER_ENGINE_ENV: BrokerEngine.FIREFOX_PATCHED.value},
            )

            self.assertEqual(
                SYNTHETIC_IDENTITY,
                installation.measure_machine().identity(SYNTHETIC_IDENTITY.graphics),
            )

    def test_public_arms_give_both_engines_this_macs_identity(self) -> None:
        identity = MAC_IDENTITY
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

        config = camoufox_config(generated, MAC_IDENTITY)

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
