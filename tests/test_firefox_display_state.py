from __future__ import annotations

import plistlib
import unittest
from unittest import mock

from tests.firefox_build_support import (
    DISPLAY_COPROCESSORS_COMMAND,
    FIXTURE_DIR,
    HID_SYSTEM_COMMAND,
    displays_asleep,
    input_idle_seconds,
    read_displays_asleep,
    read_input_idle_seconds,
)

IOREG_DIR = FIXTURE_DIR / "ioreg"


def captured(name: str) -> bytes:
    return (IOREG_DIR / name).read_bytes()


def with_power_states(source: bytes, states: dict[str, object]) -> bytes:
    coprocessors = plistlib.loads(source)
    for coprocessor in coprocessors:
        if coprocessor["role"] in states:
            coprocessor["DCPPowerState"] = states[coprocessor["role"]]
    return plistlib.dumps(coprocessors)


class DisplayStateTests(unittest.TestCase):
    def test_every_coprocessor_powered_down_reads_as_asleep(self) -> None:
        self.assertTrue(displays_asleep(captured("dcp-asleep.plist")))

    def test_the_built_in_display_powered_reads_as_awake(self) -> None:
        self.assertFalse(displays_asleep(captured("dcp-awake.plist")))

    def test_an_external_display_powered_with_the_lid_closed_reads_as_awake(
        self,
    ) -> None:
        external = with_power_states(captured("dcp-asleep.plist"), {"DCPEXT1": 4})

        self.assertFalse(displays_asleep(external))

    def test_no_display_coprocessor_reads_as_awake(self) -> None:
        self.assertFalse(displays_asleep(b""))
        self.assertFalse(displays_asleep(plistlib.dumps([])))

    def test_a_coprocessor_without_a_power_state_reads_as_awake(self) -> None:
        unknown = with_power_states(captured("dcp-asleep.plist"), {"DCP": "off"})

        self.assertFalse(displays_asleep(unknown))

    def test_the_reader_lists_the_coprocessors_through_ioreg(self) -> None:
        completed = mock.Mock(returncode=0, stdout=captured("dcp-asleep.plist"))
        with mock.patch("subprocess.run", return_value=completed) as run:
            self.assertTrue(read_displays_asleep())

        self.assertEqual(run.call_args.args[0], DISPLAY_COPROCESSORS_COMMAND)

    def test_a_failing_ioreg_reads_as_awake(self) -> None:
        completed = mock.Mock(returncode=1, stdout=captured("dcp-asleep.plist"))
        with mock.patch("subprocess.run", return_value=completed):
            self.assertFalse(read_displays_asleep())


def hid_systems(*idle_nanoseconds: object) -> bytes:
    return plistlib.dumps(
        [
            {"CFBundleIdentifier": "com.apple.iokit.IOHIDFamily", "HIDIdleTime": idle}
            for idle in idle_nanoseconds
        ]
    )


class InputIdleTests(unittest.TestCase):
    def test_the_idle_time_is_read_in_seconds(self) -> None:
        self.assertEqual(25.5, input_idle_seconds(hid_systems(25_500_000_000)))

    def test_the_most_recent_input_of_any_hid_system_counts(self) -> None:
        self.assertEqual(
            2.0, input_idle_seconds(hid_systems(90_000_000_000, 2_000_000_000))
        )

    def test_no_hid_idle_time_reads_as_unknown(self) -> None:
        self.assertIsNone(input_idle_seconds(b""))
        self.assertIsNone(input_idle_seconds(hid_systems()))
        self.assertIsNone(input_idle_seconds(hid_systems("soon")))

    def test_the_reader_asks_ioreg_for_the_hid_system(self) -> None:
        completed = mock.Mock(returncode=0, stdout=hid_systems(30_000_000_000))
        with mock.patch("subprocess.run", return_value=completed) as run:
            self.assertEqual(30.0, read_input_idle_seconds())

        self.assertEqual(run.call_args.args[0], HID_SYSTEM_COMMAND)

    def test_a_failing_ioreg_reads_as_unknown(self) -> None:
        completed = mock.Mock(returncode=1, stdout=hid_systems(30_000_000_000))
        with mock.patch("subprocess.run", return_value=completed):
            self.assertIsNone(read_input_idle_seconds())


if __name__ == "__main__":
    unittest.main()
