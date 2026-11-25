from __future__ import annotations

import os
import shutil
import subprocess
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Final
from unittest import mock

from betake import firefox_driver
from betake.firefox_driver import FirefoxDriver, FirefoxDriverConfig
from betake.launch_failures import LaunchFailureCause
from tests.firefox_live_support import FirefoxCase
from tests.live_engines import (
    Engine,
    LiveEngineSetupError,
    Platform,
    engine_specific,
    platform_specific,
    serial_live,
)

SAFE_MODE_KEY_GUARD: Final = "MOZ_DISABLE_SAFE_MODE_KEY"
OPTION_HELD_SOURCE: Final = Path(__file__).parent / "firefox_fixtures" / "option-held.c"
UNGUARDED_LAUNCH_TIMEOUT_SECONDS: Final = 10.0
LAUNCH_PLAN_TESTS: Final = "tests.test_firefox_launch.LaunchPlanTests"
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


GUARDED_LAUNCH_ENVIRONMENT: Final = firefox_driver.launch_environment


def without_safe_mode_key_guard(
    config: FirefoxDriverConfig,
    channel: Path,
    environ: Mapping[str, str] = os.environ,
) -> dict[str, str]:
    environment = GUARDED_LAUNCH_ENVIRONMENT(config, channel, environ)
    environment.pop(SAFE_MODE_KEY_GUARD, None)
    return environment


@serial_live("injects DYLD_INSERT_LIBRARIES to simulate held Option key")
@engine_specific(Engine.FIREFOX_PATCHED, covered_by=LAUNCH_PLAN_TESTS)
@platform_specific(Platform.DARWIN, needs=INSERT_LIBRARIES)
class HeldOptionKeyLaunchTests(FirefoxCase):
    async def test_a_launch_while_option_is_held_still_connects_its_driver(
        self,
    ) -> None:
        library = option_held_library(self.root)
        unguarded = FirefoxDriver(
            self.config(launch_timeout=UNGUARDED_LAUNCH_TIMEOUT_SECONDS)
        )

        with mock.patch.dict(os.environ, {INSERT_LIBRARIES: str(library)}):
            with mock.patch.object(
                firefox_driver, "launch_environment", without_safe_mode_key_guard
            ):
                cause = await self.refused_cause(unguarded)
            driver = await self.started()

        self.assertIs(LaunchFailureCause.EXPERIMENT_UNAVAILABLE, cause)
        await driver.check_health()


if __name__ == "__main__":
    unittest.main()
