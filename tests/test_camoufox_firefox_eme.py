from __future__ import annotations

import asyncio
import dataclasses
import time
import unittest
from collections.abc import Mapping
from pathlib import Path
from typing import Any, Final

from live_web.firefox_driver import (
    PATCH_GATES,
    FirefoxDriver,
    FirefoxDriverConfig,
    find_app,
    read_release,
)
from live_web.firefox_media_plugins import WIDEVINE, read_pref_lines, recorded_version
from live_web.firefox_private import PROFILE_NAME, PrivateFirefoxDriver
from tests.firefox_build_support import (
    LAUNCH_TIMEOUT_SECONDS,
    MOZILLA_APP_ENV,
    FixtureServer,
    app_from_environment,
    run_browser,
)
from tests.firefox_eme import (
    CDM_HOSTS,
    EME_PAGE,
    EME_REPORT,
    EME_SETTINGS,
    WIDEVINE_ON,
    basic_widevine_answer,
    cdm_files,
    cdm_installed,
    configuration_answers,
    eme_outcome,
    media_plugin_prefs,
    unexpected_requests,
)
from tests.firefox_live_support import FIREFOX_ENGINES, FirefoxCase
from tests.live_engines import (
    Engine,
    LiveEngineCase,
    LiveEngineSetupError,
    engine_specific,
)
from tests.outside_requests import OutsideRequestRecorder

CAMOUFOX_REPLACEMENT: Final = "#289"
GRANTED: Final = "granted"
PRIVATE_JAR: Final = "eme"
PREFS_SAVE_SECONDS: Final = 10.0
PREFS_POLL_SECONDS: Final = 0.2


def mozilla_app(patched: Path) -> Path:
    mozilla = app_from_environment(MOZILLA_APP_ENV)
    if mozilla is None:
        raise LiveEngineSetupError(
            f"set {MOZILLA_APP_ENV} to Mozilla's signed build of the patched release"
        )
    if read_release(mozilla).version != read_release(patched).version:
        raise LiveEngineSetupError(
            f"{MOZILLA_APP_ENV} is not Mozilla's build of the patched release"
        )
    return mozilla


@engine_specific(Engine.FIREFOX_PATCHED, covered_by=CAMOUFOX_REPLACEMENT)
class MozillaBuildEmeParityTests(LiveEngineCase, unittest.TestCase):
    patched: Path
    mozilla: Path

    @classmethod
    def setUpClass(cls) -> None:
        super().setUpClass()
        cls.patched = find_app(cls.engine.browser_dir)
        cls.mozilla = mozilla_app(cls.patched)

    def eme_report(self, app: Path, setting: Mapping[str, object]) -> dict[str, Any]:
        with OutsideRequestRecorder(CDM_HOSTS) as recorder:
            result = run_browser(
                app,
                variables=PATCH_GATES,
                page=EME_PAGE,
                wait_for=EME_REPORT,
                steps=None,
                prefs={**media_plugin_prefs(recorder.port), **setting},
            )
        return result.reports[EME_REPORT]

    def test_every_key_system_and_configuration_answers_as_on_mozillas_build(
        self,
    ) -> None:
        for name, setting in EME_SETTINGS.items():
            with self.subTest(setting=name):
                mozilla = self.eme_report(self.mozilla, setting)
                patched = self.eme_report(self.patched, setting)

                if name == WIDEVINE_ON:
                    self.assertEqual(GRANTED, basic_widevine_answer(mozilla))
                self.assertEqual(
                    configuration_answers(mozilla), configuration_answers(patched)
                )
                self.assertEqual(eme_outcome(mozilla), eme_outcome(patched))


@engine_specific(*FIREFOX_ENGINES, covered_by=CAMOUFOX_REPLACEMENT)
class CdmAtSetupTests(FirefoxCase):
    def media_config(
        self, recorder: OutsideRequestRecorder, setting: Mapping[str, object]
    ) -> FirefoxDriverConfig:
        config = self.config()
        return dataclasses.replace(
            config,
            extra_prefs={
                **config.extra_prefs,
                **media_plugin_prefs(recorder.port),
                **setting,
            },
        )

    async def launched(
        self, recorder: OutsideRequestRecorder, setting: Mapping[str, object]
    ) -> tuple[FirefoxDriver, Path]:
        config = self.media_config(recorder, setting)
        return await self.started(FirefoxDriver(config)), config.profile_dir

    async def recorded_cdm(self, profile: Path) -> str | None:
        deadline = time.monotonic() + PREFS_SAVE_SECONDS
        while time.monotonic() < deadline:
            version = recorded_version(WIDEVINE, read_pref_lines(profile))
            if version is not None:
                return version
            await asyncio.sleep(PREFS_POLL_SECONDS)
        return None

    async def test_a_private_browser_reuses_the_main_profiles_cdm(self) -> None:
        with (
            OutsideRequestRecorder(CDM_HOSTS) as recorder,
            FixtureServer() as site,
        ):
            config = self.media_config(recorder, EME_SETTINGS[WIDEVINE_ON])
            await self.started(FirefoxDriver(config))
            self.assertIsNotNone(await self.recorded_cdm(config.profile_dir))
            recorder.take()
            private = PrivateFirefoxDriver(config)
            await self.started(private)
            assert private.scratch is not None
            private_profile = private.scratch / PROFILE_NAME
            before_first_page = cdm_files(private_profile)
            installed = cdm_installed(private_profile)
            await private.create_tab(f"{site.base_url}/{EME_PAGE}", jar=PRIVATE_JAR)
            report = await asyncio.to_thread(
                site.wait_for, EME_REPORT, LAUNCH_TIMEOUT_SECONDS
            )
            await private.stop()
            requests = recorder.take()

        self.assertTrue(installed, before_first_page)
        self.assertEqual(GRANTED, basic_widevine_answer(report))
        self.assertEqual([], [f"{r.method} {r.host}" for r in requests])

    async def test_the_cdm_is_in_the_profile_before_the_first_page_loads(
        self,
    ) -> None:
        with (
            OutsideRequestRecorder(CDM_HOSTS) as recorder,
            FixtureServer() as site,
        ):
            driver, profile = await self.launched(recorder, EME_SETTINGS[WIDEVINE_ON])
            before_first_page = cdm_files(profile)
            installed = cdm_installed(profile)
            await driver.create_tab(f"{site.base_url}/{EME_PAGE}")
            report = await asyncio.to_thread(
                site.wait_for, EME_REPORT, LAUNCH_TIMEOUT_SECONDS
            )
            await driver.stop()
            requests = recorder.take()

        self.assertTrue(installed, before_first_page)
        self.assertEqual(GRANTED, basic_widevine_answer(report))
        self.assertEqual([], unexpected_requests(requests))

    async def test_a_profile_without_widevine_fetches_no_cdm(self) -> None:
        for name, setting in EME_SETTINGS.items():
            if name == WIDEVINE_ON:
                continue
            with self.subTest(setting=name):
                with OutsideRequestRecorder(CDM_HOSTS) as recorder:
                    driver, profile = await self.launched(recorder, setting)
                    await driver.stop()
                    requests = recorder.take()

                self.assertEqual([], cdm_files(profile))
                self.assertEqual([], [r for r in requests if r.tunnelled])


if __name__ == "__main__":
    unittest.main()
