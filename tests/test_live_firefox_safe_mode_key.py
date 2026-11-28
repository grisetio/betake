from __future__ import annotations

import os
import shutil
import subprocess
import unittest
from pathlib import Path
from typing import Final
from unittest import mock

from tests.firefox_live_support import FirefoxCase
from tests.live_engines import (
    Engine,
    LiveEngineSetupError,
    Platform,
    engine_specific,
    platform_specific,
    serial_live,
)

OPTION_HELD_SOURCE: Final = Path(__file__).parent / "firefox_fixtures" / "option-held.c"
LAUNCH_PLAN_TESTS: Final = "crates/betake-firefox/tests/launch_vectors.rs"
INSERT_LIBRARIES: Final = "DYLD_INSERT_LIBRARIES"


def option_held_library(directory: Path) -> Path:
    compiler = shutil.which("cc")
    if compiler is None:
        raise LiveEngineSetupError("the held-Option launch needs a C compiler")
    library = directory / "option-held.dylib"
    subprocess.run(
        [
            compiler,
            "-dynamiclib",
            "-framework",
            "Carbon",
            "-o",
            str(library),
            str(OPTION_HELD_SOURCE),
        ],
        check=True,
        capture_output=True,
    )
    return library


@serial_live("injects DYLD_INSERT_LIBRARIES to simulate held Option key")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=LAUNCH_PLAN_TESTS)
@platform_specific(Platform.DARWIN, needs=INSERT_LIBRARIES)
class HeldOptionKeyLaunchTests(FirefoxCase):
    async def test_a_launch_while_option_is_held_still_connects_its_driver(
        self,
    ) -> None:
        library = option_held_library(self.root)

        with mock.patch.dict(os.environ, {INSERT_LIBRARIES: str(library)}):
            driver = await self.started()

        await driver.check_health()


if __name__ == "__main__":
    unittest.main()
