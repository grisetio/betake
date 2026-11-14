from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path

from betake.machine_identity import Area, Size
from betake.machine_measure import (
    BUILT_IN_DISPLAY,
    DISPLAYS_COMMAND,
    FONTCONFIG_COMMAND,
    LANGUAGES_COMMAND,
    MAC_FONTS_COMMAND,
    SCREEN_COMMAND,
    WORKAREA_COMMAND,
    XRANDR_COMMAND,
    MachineMeasureError,
    MeasuredMachine,
    connected_displays,
    locale_languages,
    measure_machine,
    parse_languages,
    xrandr_display,
)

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
MAC_OUTPUTS = {
    DISPLAYS_COMMAND: json.dumps(DISPLAYS),
    SCREEN_COMMAND: json.dumps(SCREEN),
    LANGUAGES_COMMAND: '(\n    "en-US",\n    "ms-MY"\n)',
    MAC_FONTS_COMMAND: json.dumps(["Helvetica", "Arial", "Arial"]),
}
XRANDR = """Screen 0: minimum 8 x 8, current 4480 x 1440, maximum 32767 x 32767
DP-1 connected 2560x1440+1920+0 (normal left inverted right x axis y axis) 597mm x 336mm
   2560x1440     59.95 +  143.97*
   1920x1080     60.00
HDMI-1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 527mm x 296mm
   1920x1080     60.00 +  74.97*
HDMI-2 disconnected (normal left inverted right x axis y axis)
   1280x720      60.00*
"""
FONTCONFIG = "DejaVu Sans\nNoto Serif\nDejaVu Sans\nbad\x01name\n"


def mac_run(command: tuple[str, ...]) -> str:
    return MAC_OUTPUTS[command]


MAC_IDENTITY = measure_machine(
    "darwin",
    run=mac_run,
    read_link=lambda _path: "/var/db/timezone/zoneinfo/Europe/Paris",
    cores=12,
).identity(None)


class LinuxMachine:
    def __init__(self, root: Path) -> None:
        self.connectors = root / "drm"
        self.connectors.mkdir()
        self.outputs = {FONTCONFIG_COMMAND: FONTCONFIG, XRANDR_COMMAND: XRANDR}

    def connector(self, name: str, status: str) -> None:
        directory = self.connectors / f"card0-{name}"
        directory.mkdir()
        (directory / "status").write_text(f"{status}\n")

    def measure(
        self, environ: dict[str, str], link: str | None = None
    ) -> MeasuredMachine:
        def read_link(_path: Path) -> str:
            if link is None:
                raise FileNotFoundError
            return link

        return measure_machine(
            "linux",
            run=self.outputs.__getitem__,
            environ=environ,
            read_link=read_link,
            connectors=self.connectors,
            cores=4,
        )


class MacMeasureTests(unittest.TestCase):
    def test_the_main_display_zone_languages_and_fonts_make_the_identity(
        self,
    ) -> None:
        identity = MAC_IDENTITY

        self.assertEqual(Size(1512, 982), identity.screen)
        self.assertEqual(Area(0, 32, 1512, 950), identity.available)
        self.assertEqual(2, identity.pixel_ratio)
        self.assertEqual((30, True), (identity.colour_depth, identity.hdr))
        self.assertEqual(120, identity.refresh_rate)
        self.assertEqual(12, identity.logical_cores)
        self.assertEqual("Europe/Paris", identity.time_zone)
        self.assertEqual(("en-US", "ms-MY"), identity.languages)
        self.assertEqual(("Arial", "Helvetica"), identity.fonts)

    def test_a_standard_range_display_presents_24_bit_colour(self) -> None:
        MAC_OUTPUTS[SCREEN_COMMAND] = json.dumps({**SCREEN, "edr": 1.0})
        try:
            identity = measure_machine(
                "darwin", run=mac_run, read_link=lambda _path: "zoneinfo/UTC"
            ).identity(None)
        finally:
            MAC_OUTPUTS[SCREEN_COMMAND] = json.dumps(SCREEN)

        self.assertEqual((24, False), (identity.colour_depth, identity.hdr))

    def test_a_mac_without_a_main_display_presents_the_built_in_display(
        self,
    ) -> None:
        outputs = {**MAC_OUTPUTS, DISPLAYS_COMMAND: "{}"}
        machine = measure_machine(
            "darwin", run=outputs.__getitem__, read_link=lambda _path: "zoneinfo/UTC"
        )

        self.assertIsNone(machine.display)
        self.assertEqual(BUILT_IN_DISPLAY, machine.presented_display)

    def test_language_lists_keep_order_and_drop_repeats(self) -> None:
        self.assertEqual(
            ("en-GB", "fr"), parse_languages('(\n    "en-GB",\n    fr,\n    "EN-gb"\n)')
        )

    def test_a_link_outside_the_zone_database_names_no_zone(self) -> None:
        with self.assertRaisesRegex(MachineMeasureError, "betake machine identity"):
            measure_machine("darwin", run=mac_run, read_link=lambda _path: "/etc/x")


class LinuxMeasureTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.machine = LinuxMachine(Path(directory.name))

    def test_a_server_with_only_a_virtual_console_presents_the_built_in_display(
        self,
    ) -> None:
        self.machine.connector("Virtual-1", "connected")
        self.machine.connector("HDMI-A-1", "disconnected")

        identity = self.machine.measure({"LANG": "en_US.UTF-8"}).identity(None)

        self.assertEqual(BUILT_IN_DISPLAY.screen, identity.screen)
        self.assertEqual(Area(0, 0, 1920, 1080), identity.available)
        self.assertEqual(
            (1, 24, False, 60),
            (
                identity.pixel_ratio,
                identity.colour_depth,
                identity.hdr,
                identity.refresh_rate,
            ),
        )
        self.assertEqual("UTC", identity.time_zone)
        self.assertEqual(("en-US",), identity.languages)
        self.assertEqual(("DejaVu Sans", "Noto Serif"), identity.fonts)
        self.assertEqual(4, identity.logical_cores)

    def test_an_x_display_presents_its_primary_output_and_work_area(self) -> None:
        self.machine.outputs[WORKAREA_COMMAND] = (
            "_NET_WORKAREA = 0, 32, 1920, 1048, 0, 32, 1920, 1048"
        )

        display = xrandr_display(XRANDR, self.machine.outputs[WORKAREA_COMMAND])

        assert display is not None
        self.assertEqual(Size(1920, 1080), display.screen)
        self.assertEqual(Area(0, 32, 1920, 1048), display.available)
        self.assertEqual(75, display.refresh_rate)

    def test_a_connected_monitor_without_an_x_display_cannot_be_measured(
        self,
    ) -> None:
        self.machine.connector("HDMI-A-1", "connected")

        with self.assertRaisesRegex(
            MachineMeasureError, "DISPLAY.*betake machine identity"
        ):
            self.machine.measure({"LANG": "en_US.UTF-8"})
        self.assertEqual(("HDMI-A-1",), connected_displays(self.machine.connectors))

    def test_a_machine_with_no_named_language_says_how_to_name_one(self) -> None:
        with self.assertRaisesRegex(MachineMeasureError, "LANG"):
            self.machine.measure({"LANG": "C.UTF-8"})

    def test_locales_become_language_tags_in_preference_order(self) -> None:
        self.assertEqual(
            ("fr-CA", "en-US"),
            locale_languages({"LANGUAGE": "fr_CA:en_US", "LANG": "en_US.UTF-8"}),
        )
        self.assertEqual(("de-DE",), locale_languages({"LC_ALL": "de_DE.UTF-8@euro"}))

    def test_the_zone_comes_from_the_system_link(self) -> None:
        identity = self.machine.measure(
            {"LANG": "en_US.UTF-8"}, "/etc/zoneinfo/Europe/Berlin"
        ).identity(None)

        self.assertEqual("Europe/Berlin", identity.time_zone)


if __name__ == "__main__":
    unittest.main()
