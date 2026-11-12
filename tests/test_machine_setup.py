from __future__ import annotations

import dataclasses
import stat
import tempfile
import unittest
from pathlib import Path

from betake.machine_identity import (
    Graphics,
    IdentityField,
    MachineIdentity,
    load_machine_identity,
)
from betake.machine_measure import MeasuredDisplay, MeasuredMachine
from betake.machine_setup import MachineSetup, MachineSetupError
from tests.test_machine_measure import MAC_IDENTITY

SERVER = MeasuredMachine(
    display=None,
    fonts=("Noto Serif", "DejaVu Sans"),
    logical_cores=4,
    time_zone="UTC",
    languages=("en-US",),
)
GPU = Graphics("Mesa", "llvmpipe")


class MachineSetupTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.data_dir = Path(directory.name) / "data"
        self.machine = SERVER

    def setup(self) -> MachineSetup:
        return MachineSetup(
            self.data_dir, measure=lambda: self.machine, repository=Path("/nowhere")
        )

    def test_identity_fields_are_the_identitys_fields(self) -> None:
        self.assertEqual(
            [field.value for field in IdentityField],
            list(MachineIdentity.__dataclass_fields__),
        )

    def test_the_first_launch_sets_up_an_owner_only_identity_and_says_so(
        self,
    ) -> None:
        setup = self.setup()

        report = setup.apply()

        self.assertTrue(report.set_up)
        self.assertEqual(report.identity, load_machine_identity(setup.path))
        self.assertEqual(0o600, stat.S_IMODE(setup.path.stat().st_mode))
        self.assertEqual(0o700, stat.S_IMODE(setup.path.parent.stat().st_mode))
        notice = report.notice
        assert notice is not None
        self.assertIn("set up this machine's identity: screen 1920x1080", notice)
        self.assertIn("built-in display", notice)
        self.assertTrue(notice.endswith("betake machine identity shows it"))
        self.assertEqual((report,), setup.take_reports())
        self.assertEqual((), setup.take_reports())

    def test_an_unchanged_machine_keeps_a_byte_identical_identity(self) -> None:
        self.setup().apply()
        stored = self.setup().path.read_bytes()
        modified = self.setup().path.stat().st_mtime_ns
        self.machine = dataclasses.replace(SERVER, fonts=tuple(reversed(SERVER.fonts)))

        setup = self.setup()
        report = setup.apply()

        self.assertEqual((), report.changes)
        self.assertIsNone(report.notice)
        self.assertEqual(stored, setup.path.read_bytes())
        self.assertEqual(modified, setup.path.stat().st_mtime_ns)
        self.assertEqual((), setup.take_reports())

    def test_a_changed_machine_replaces_only_the_identity_and_lists_the_change(
        self,
    ) -> None:
        self.setup().apply()
        profile = self.data_dir / "firefox-profile" / "cookies.sqlite"
        profile.parent.mkdir()
        profile.write_bytes(b"signed in")
        self.machine = dataclasses.replace(
            SERVER, time_zone="Europe/Paris", fonts=(*SERVER.fonts, "Inter")
        )

        setup = self.setup()
        pending = setup.pending()
        self.assertEqual("UTC", load_machine_identity(setup.path).time_zone)
        report = setup.apply()

        self.assertEqual(
            [
                (IdentityField.FONTS, "2 fonts", "3 fonts; added Inter"),
                (IdentityField.TIME_ZONE, "UTC", "Europe/Paris"),
            ],
            [(change.field, change.old, change.new) for change in report.changes],
        )
        self.assertEqual(pending.changes, report.changes)
        self.assertEqual("Europe/Paris", load_machine_identity(setup.path).time_zone)
        self.assertEqual(b"signed in", profile.read_bytes())
        notice = report.notice
        assert notice is not None
        self.assertIn("time zone UTC -> Europe/Paris", notice)

    def test_the_browsers_renderer_joins_the_set_up_then_counts_as_a_change(
        self,
    ) -> None:
        setup = self.setup()
        setup.apply()
        setup.observe_graphics(GPU)

        (report,) = setup.take_reports()
        self.assertTrue(report.set_up)
        self.assertEqual(GPU, report.identity.graphics)
        self.assertEqual(GPU, load_machine_identity(setup.path).graphics)

        relaunch = self.setup()
        self.assertEqual((), relaunch.apply().changes)
        self.assertEqual(GPU, relaunch.current().graphics)
        relaunch.observe_graphics(Graphics("Apple", "Apple M2"))
        (changed,) = relaunch.take_reports()
        self.assertEqual(
            [(IdentityField.GRAPHICS, "Mesa / llvmpipe", "Apple / Apple M2")],
            [(change.field, change.old, change.new) for change in changed.changes],
        )

    def test_a_connected_display_replaces_the_built_in_one(self) -> None:
        self.setup().apply()
        self.machine = dataclasses.replace(
            SERVER,
            display=MeasuredDisplay(
                screen=MAC_IDENTITY.screen,
                available=MAC_IDENTITY.available,
                pixel_ratio=2,
                colour_depth=30,
                hdr=True,
                refresh_rate=120,
            ),
        )

        report = self.setup().apply()

        self.assertFalse(report.built_in_display)
        self.assertEqual(
            {
                IdentityField.SCREEN,
                IdentityField.AVAILABLE,
                IdentityField.PIXEL_RATIO,
                IdentityField.COLOUR_DEPTH,
                IdentityField.HDR,
                IdentityField.REFRESH_RATE,
            },
            {change.field for change in report.changes},
        )

    def test_an_unusable_stored_identity_says_how_to_start_again(self) -> None:
        setup = self.setup()
        setup.apply()
        setup.path.write_text("{}")

        with self.assertRaisesRegex(
            MachineSetupError, "remove that file.*betake machine identity"
        ):
            self.setup().apply()

    def test_an_identity_inside_the_repository_is_refused(self) -> None:
        setup = MachineSetup(
            self.data_dir, measure=lambda: self.machine, repository=self.data_dir
        )

        with self.assertRaisesRegex(MachineSetupError, "BETAKE_DATA_DIR"):
            setup.apply()


if __name__ == "__main__":
    unittest.main()
