from __future__ import annotations

import asyncio
import unittest
from pathlib import Path
from typing import Final, cast

from benchmark.engine.builds import find_app
from tests.firefox_live_support import (
    FirefoxAddonCase,
    mozilla_app,
    needs_mozilla_build,
)
from tests.live_engines import Engine, engine_specific, serial_live
from tests.network_fingerprint import Record, differences
from tests.network_fingerprint_fixture import (
    PAGE,
    RESOURCES,
    ensure_private_directory,
    fingerprint_server,
    settle,
    undriven_capture,
)

PATCHED_FIREFOX_ISSUE: Final = "#289"


@serial_live("compares network fingerprint against Mozilla build")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=PATCHED_FIREFOX_ISSUE)
@needs_mozilla_build
class NetworkFingerprintTests(FirefoxAddonCase):
    maxDiff = None
    patched: Path
    mozilla: Path

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.patched = find_app(cls.engine.browser_dir)
        cls.mozilla = mozilla_app(cls.patched)

    async def driven_capture(self) -> Record:
        with fingerprint_server() as server:
            config = self.addon_config()
            profile = Path(cast("str", config["profile_dir"]))
            ensure_private_directory(profile)
            server.trust_in(profile)
            driver = await self.launched(config)
            await driver.create_tab(server.url(PAGE))
            await asyncio.to_thread(settle, server)
            return server.capture()

    def assert_complete(self, record: Record) -> None:
        self.assertEqual(sorted(RESOURCES), record["served"])
        connections = cast("list[Record]", record["connections"])
        self.assertTrue(connections)
        for connection in connections:
            self.assertEqual("h2", connection["alpn"])
            self.assertIsNotNone(connection["tls"])
        quic = cast("Record | None", record["quic"])
        self.assertIsNotNone(quic)
        assert quic is not None
        self.assertIsNotNone(quic["tls"])

    async def test_the_patched_build_shows_mozillas_network_fingerprint(
        self,
    ) -> None:
        reference = await asyncio.to_thread(undriven_capture, self.mozilla)
        undriven = await asyncio.to_thread(undriven_capture, self.patched)
        driven = await self.driven_capture()

        self.assert_complete(reference)
        for run, record in (("undriven", undriven), ("driven", driven)):
            with self.subTest(run=run):
                self.assertEqual([], differences(reference, record))


if __name__ == "__main__":
    unittest.main()
