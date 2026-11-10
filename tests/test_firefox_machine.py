from __future__ import annotations

import dataclasses
import tempfile
import unittest
from pathlib import Path
from typing import cast

from live_web.firefox_channel import FirefoxChannel
from live_web.firefox_driver import (
    FirefoxBuild,
    FirefoxDriver,
    FirefoxDriverConfig,
    FirefoxRelease,
    reported_graphics,
)
from live_web.firefox_private import PrivateFirefoxDriver
from live_web.machine_identity import Graphics, MachineIdentity
from live_web.protocol import ProtocolError
from tests.machine_identity_fixtures import SYNTHETIC_IDENTITY

MEASURED = dataclasses.replace(SYNTHETIC_IDENTITY, time_zone="UTC")


class Machine:
    def __init__(self) -> None:
        self.observed: list[Graphics | None] = []

    def current(self) -> MachineIdentity:
        return MEASURED

    def observe_graphics(self, graphics: Graphics | None) -> None:
        self.observed.append(graphics)


class Channel:
    def __init__(self, answer: object) -> None:
        self.answer = answer
        self.calls: list[str] = []

    async def call(self, command: str, timeout: float) -> object:
        self.calls.append(command)
        if isinstance(self.answer, ProtocolError):
            raise self.answer
        return self.answer


class MachineDriverTests(unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.config = FirefoxDriverConfig(
            profile_dir=root / "profile",
            browser_dir=root / "browser",
            build=FirefoxBuild.PATCHED,
            release=FirefoxRelease("159.0", "1"),
            profile_authority_path=root / "authority.json",
            machine_identity=SYNTHETIC_IDENTITY,
        )
        self.machine = Machine()

    async def test_each_launch_presents_the_machine_as_measured_then(self) -> None:
        driver = FirefoxDriver(self.config, machine=self.machine)

        await driver._present_machine()

        self.assertEqual(MEASURED, driver._config.machine_identity)

    async def test_the_main_browser_reports_its_renderer_and_the_private_one_does_not(
        self,
    ) -> None:
        answer = {"vendor": "Mesa", "renderer": "llvmpipe"}
        main = FirefoxDriver(self.config, machine=self.machine)
        private = PrivateFirefoxDriver(self.config, machine=self.machine)
        private_channel = Channel(answer)

        await main._observe_machine(cast("FirefoxChannel", Channel(answer)))
        await private._observe_machine(cast("FirefoxChannel", private_channel))

        self.assertEqual([Graphics("Mesa", "llvmpipe")], self.machine.observed)
        self.assertEqual([], private_channel.calls)

    async def test_a_browser_that_cannot_answer_leaves_the_renderer_alone(
        self,
    ) -> None:
        driver = FirefoxDriver(self.config, machine=self.machine)

        await driver._observe_machine(
            cast("FirefoxChannel", Channel(ProtocolError("browser_crashed", "gone")))
        )

        self.assertEqual([], self.machine.observed)

    def test_only_plain_text_names_a_renderer(self) -> None:
        self.assertIsNone(reported_graphics(None))
        self.assertIsNone(reported_graphics({"vendor": "Mesa"}))
        self.assertIsNone(reported_graphics({"vendor": "x\n", "renderer": "y"}))
        self.assertEqual(
            Graphics("Apple", "Apple M1"),
            reported_graphics({"vendor": "Apple", "renderer": "Apple M1"}),
        )


if __name__ == "__main__":
    unittest.main()
