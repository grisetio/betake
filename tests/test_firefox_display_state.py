from __future__ import annotations

import plistlib
import unittest
from unittest import mock

from tests.firefox_build_support import (
    DISPLAY_COPROCESSORS_COMMAND,
    FIXTURE_DIR,
    displays_asleep,
    read_displays_asleep,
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


if __name__ == "__main__":
    unittest.main()
