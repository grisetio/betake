from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from typing import Any

from live_web.device_identity import IDENTITY_VERSION
from live_web.machine_identity import (
    MACHINE_IDENTITY_VERSION,
    Area,
    Graphics,
    MachineIdentity,
    MachineIdentityError,
    Size,
    encoded_identity,
    load_machine_identity,
    source_repository,
)
from tests.machine_identity_fixtures import (
    CAPTURED_ONLY,
    SYNTHETIC_IDENTITY,
    synthetic_capture,
)

MACHINE_FIELDS = frozenset(
    {
        "version",
        "screen",
        "available",
        "pixel_ratio",
        "colour_depth",
        "hdr",
        "refresh_rate",
        "graphics",
        "fonts",
        "logical_cores",
        "time_zone",
        "languages",
    }
)


class CaptureTests(unittest.TestCase):
    def test_a_capture_gives_the_machine_values_it_holds(self) -> None:
        self.assertEqual(
            MachineIdentity(
                screen=Size(1440, 900),
                available=Area(0, 25, 1440, 824),
                pixel_ratio=2,
                colour_depth=30,
                hdr=True,
                refresh_rate=100,
                graphics=Graphics("Synthetic Graphics Vendor", "Synthetic Renderer 0"),
                fonts=("Synthetic Sans", "Synthetic Mono"),
                logical_cores=10,
                time_zone="Pacific/Chatham",
                languages=("en-NZ", "mi"),
            ),
            MachineIdentity.from_capture(synthetic_capture()),
        )

    def test_only_machine_values_are_encoded(self) -> None:
        text = encoded_identity(SYNTHETIC_IDENTITY).decode()

        self.assertEqual(MACHINE_FIELDS, set(json.loads(text)))
        for captured in CAPTURED_ONLY:
            self.assertNotIn(captured, text)

    def test_fields_a_capture_does_not_know_are_ignored(self) -> None:
        record = synthetic_capture()
        record["device"]["screen"]["SYNTHETIC-EXTRA"] = "SYNTHETIC-EXTRA-VALUE"
        record["device"]["SYNTHETIC-EXTRA"] = {"value": "SYNTHETIC-EXTRA-VALUE"}
        record["SYNTHETIC-EXTRA"] = "SYNTHETIC-EXTRA-VALUE"

        identity = MachineIdentity.from_capture(record)

        self.assertEqual(SYNTHETIC_IDENTITY, identity)
        self.assertNotIn(b"SYNTHETIC-EXTRA", encoded_identity(identity))

    def test_the_machine_identity_is_one_version_after_the_generated_one(
        self,
    ) -> None:
        self.assertEqual(IDENTITY_VERSION + 1, MACHINE_IDENTITY_VERSION)
        self.assertEqual(
            MACHINE_IDENTITY_VERSION,
            json.loads(encoded_identity(SYNTHETIC_IDENTITY))["version"],
        )

    def test_the_repository_is_the_checkout_holding_the_module(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            repository = root / "repository"
            module = repository / "src" / "live_web" / "machine_identity.py"
            module.parent.mkdir(parents=True)
            (repository / ".git").write_text("gitdir: elsewhere\n")

            self.assertEqual(repository.resolve(), source_repository(module))
            self.assertIsNone(source_repository(root / "installed" / "module.py"))


class ImpossibleCaptureTests(unittest.TestCase):
    def refused(self, change: Any) -> str:
        record = synthetic_capture()
        change(record["device"], record)
        with self.assertRaises(MachineIdentityError) as caught:
            MachineIdentity.from_capture(record)
        return str(caught.exception)

    def test_a_capture_an_agent_made_is_refused(self) -> None:
        def agent(device: dict[str, Any], record: dict[str, Any]) -> None:
            record["config"]["mode"] = "agent"

        self.assertIn("person", self.refused(agent))

    def test_a_pixel_ratio_no_mac_presents_is_refused(self) -> None:
        def zoomed(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["window"]["devicePixelRatio"] = 2.4

        self.assertIn("zoomed", self.refused(zoomed))

    def test_hdr_at_the_standard_depth_is_refused(self) -> None:
        def standard(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["colorDepth"] = device["screen"]["pixelDepth"] = 24

        self.assertIn("HDR", self.refused(standard))

    def test_disagreeing_depths_are_refused(self) -> None:
        def mixed(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["pixelDepth"] = 24

        self.assertIn("disagree", self.refused(mixed))

    def test_frames_from_a_sleeping_display_are_refused(self) -> None:
        def asleep(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["frames"].update(medianMs=130.0, p10Ms=129.5, p90Ms=130.5)

        self.assertIn("refresh rate", self.refused(asleep))

    def test_uneven_frames_are_refused(self) -> None:
        def uneven(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["frames"].update(p10Ms=8.3, p90Ms=16.7)

        self.assertIn("uneven", self.refused(uneven))

    def test_a_capture_without_frame_spread_is_refused(self) -> None:
        def missing(device: dict[str, Any], record: dict[str, Any]) -> None:
            del device["frames"]["p90Ms"]

        self.assertIn("frame intervals", self.refused(missing))

    def test_an_available_screen_outside_the_screen_is_refused(self) -> None:
        def outside(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["screen"]["availHeight"] = 900

        self.assertIn("outside", self.refused(outside))

    def test_an_unknown_time_zone_is_refused(self) -> None:
        def unknown(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["intl"]["timeZone"] = "Synthetic/Nowhere"

        self.assertIn("time zone", self.refused(unknown))

    def test_repeated_languages_are_refused(self) -> None:
        def repeated(device: dict[str, Any], record: dict[str, Any]) -> None:
            device["navigator"]["languages"] = ["en-NZ", "EN-nz"]

        self.assertIn("languages", self.refused(repeated))

    def test_a_capture_without_webgl_keeps_no_renderer(self) -> None:
        record = synthetic_capture()
        record["device"]["webgl"] = {"error": "SYNTHETIC-ERROR"}

        self.assertIsNone(MachineIdentity.from_capture(record).graphics)


class StoredIdentityTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory = Path(directory.name) / "profile"
        self.directory.mkdir(mode=0o700)
        self.path = self.directory / "machine-identity.json"

    def write(self, record: dict[str, Any], mode: int = 0o600) -> None:
        self.path.write_text(json.dumps(record))
        self.path.chmod(mode)

    def test_a_file_others_can_read_is_refused(self) -> None:
        self.write(SYNTHETIC_IDENTITY.record(), 0o644)

        with self.assertRaisesRegex(MachineIdentityError, "safely"):
            load_machine_identity(self.path)

    def test_a_stored_identity_with_other_fields_is_refused(self) -> None:
        self.write({**SYNTHETIC_IDENTITY.record(), "userAgent": "SYNTHETIC"})

        with self.assertRaisesRegex(MachineIdentityError, "other fields"):
            load_machine_identity(self.path)

    def test_an_encoded_identity_loads_back(self) -> None:
        self.path.write_bytes(encoded_identity(SYNTHETIC_IDENTITY))
        self.path.chmod(0o600)

        self.assertEqual(SYNTHETIC_IDENTITY, load_machine_identity(self.path))

    def test_a_stored_identity_of_another_version_is_refused(self) -> None:
        self.write({**SYNTHETIC_IDENTITY.record(), "version": IDENTITY_VERSION})

        with self.assertRaisesRegex(MachineIdentityError, "version"):
            load_machine_identity(self.path)


if __name__ == "__main__":
    unittest.main()
