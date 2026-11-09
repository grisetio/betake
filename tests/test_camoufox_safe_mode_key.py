from __future__ import annotations

import asyncio
import os
import tempfile
import unittest
from pathlib import Path
from typing import Final
from unittest import mock

from live_web import camoufox_driver
from live_web.camoufox_driver import (
    AsyncCamoufoxTransport,
    CamoufoxLaunch,
    create_or_load_identity,
    executable_path,
    read_browser_build,
)
from tests.live_engines import (
    Engine,
    LiveEngineCase,
    engine_specific,
    kill_browsers_launched_under,
)
from tests.test_camoufox_firefox_safe_mode_key import option_held_library

UNGUARDED_LAUNCH_TIMEOUT_SECONDS: Final = 30.0
TRANSPORT_TESTS: Final = "tests.test_camoufox_driver.CamoufoxLifecycleTests"


@engine_specific(Engine.CAMOUFOX, covered_by=TRANSPORT_TESTS)
class HeldOptionKeyLaunchTests(LiveEngineCase, unittest.IsolatedAsyncioTestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.addCleanup(self.assert_no_browser_left, self.root)

    def launch(self, name: str) -> CamoufoxLaunch:
        browser_dir = self.engine.browser_dir
        profile_dir = self.root / name
        return CamoufoxLaunch(
            executable_path=executable_path(browser_dir),
            user_data_dir=profile_dir,
            identity=create_or_load_identity(profile_dir / "identity.json"),
            firefox_version=int(read_browser_build(browser_dir).partition(".")[0]),
            disable_addons=True,
        )

    async def test_a_launch_while_option_is_held_still_connects(self) -> None:
        library = option_held_library(self.root)
        unguarded = self.launch("unguarded")

        with mock.patch.dict(os.environ, {"DYLD_INSERT_LIBRARIES": str(library)}):
            with (
                mock.patch.object(camoufox_driver, "LAUNCH_ENVIRONMENT", {}),
                self.assertRaises(TimeoutError),
            ):
                await asyncio.wait_for(
                    AsyncCamoufoxTransport().launch(unguarded),
                    UNGUARDED_LAUNCH_TIMEOUT_SECONDS,
                )
            kill_browsers_launched_under(self.root)
            transport = AsyncCamoufoxTransport()
            context = await transport.launch(self.launch("guarded"))

        try:
            page = await context.new_page()
            self.assertEqual(2, await page.evaluate("1 + 1"))
        finally:
            await transport.shutdown(context)


if __name__ == "__main__":
    unittest.main()
